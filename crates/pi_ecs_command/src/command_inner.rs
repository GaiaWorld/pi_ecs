//! 命令服务配对芯；类型化队列与短借生命周期。
use pi_ecs_types::error::{classified_error, ErrorKind};
use std::{
    any::{Any, TypeId},
    collections::{HashMap, VecDeque},
    sync::RwLockReadGuard,
};

impl CommandHub {
    pub(super) fn new_inner() -> Result<Self, EcsError> {
        Ok(Self {
            endpoint: CommandEndpoint {
                control: Arc::new(CommandControl {
                    lifecycle: RwLock::new(CommandLifecycle { closed: false }),
                }),
                queues: HashMap::new(),
            },
        })
    }
    pub(super) fn close_inner(&mut self) {
        // The write lock waits for in-flight queue operations. Once closed,
        // even surviving senders cannot submit while cleanup is in progress.
        self.endpoint
            .control
            .lifecycle
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .closed = true;
        let queues = std::mem::take(&mut self.endpoint.queues);
        // Detach every queue before dropping any C, including when C::drop panics.
        let pending: Vec<_> = queues
            .values()
            .map(|entry| (entry.detach)(entry.typed.as_ref()))
            .collect();
        drop(pending);
    }
    pub(super) fn drop_inner(&mut self) {
        self.close_inner();
    }
    pub(super) fn register_inner<C: Send + 'static>(
        &mut self,
        capacity: CommandCapacity,
    ) -> Result<(), EcsError> {
        let _lifecycle = open(&self.endpoint.control)?;
        if let Some(entry) = self.endpoint.queues.get(&TypeId::of::<C>()) {
            let queue = typed_queue::<C>(entry.typed.as_ref());
            return if queue.capacity == capacity {
                Ok(())
            } else {
                Err(classified_error(ErrorKind::InvalidInput, "队列容量不一致"))
            };
        }
        let queue = Arc::new(CommandQueue::<C> {
            control: self.endpoint.control.clone(),
            capacity,
            state: Mutex::new(CommandQueueState {
                ready: VecDeque::new(),
                next_ready: 0,
                occupied: false,
                last_receiver_claim: 0,
            }),
        });
        self.endpoint.queues.insert(
            TypeId::of::<C>(),
            QueueEntry {
                receiver_claimed: |typed| lock_queue(typed_queue::<C>(typed)).occupied,
                typed: Box::new(queue),
                detach: detach_queue::<C>,
            },
        );
        Ok(())
    }
    fn queue<C: Send + 'static>(&self) -> Result<Arc<CommandQueue<C>>, EcsError> {
        let _lifecycle = open(&self.endpoint.control)?;
        let entry = self
            .endpoint
            .queues
            .get(&TypeId::of::<C>())
            .ok_or_else(|| classified_error(ErrorKind::NotFound, "命令类型未登记"))?;
        Ok(typed_queue::<C>(entry.typed.as_ref()).clone())
    }
    pub(super) fn sender_inner<C: Send + 'static>(&self) -> Result<CommandSender<C>, EcsError> {
        Ok(CommandSender {
            queue: self.queue::<C>()?,
        })
    }
    pub(super) fn receiver_inner<C: Send + 'static>(
        &mut self,
    ) -> Result<CommandReceiver<C>, EcsError> {
        let queue = self.queue::<C>()?;
        let claim = {
            let mut state = lock_queue(&queue);
            if state.occupied {
                return Err(classified_error(ErrorKind::AlreadyExists, "消费资格已领取"));
            }
            let claim = state.last_receiver_claim.checked_add(1).ok_or_else(|| {
                classified_error(ErrorKind::ResourceExhausted, "命令消费资格编号耗尽")
            })?;
            state.last_receiver_claim = claim;
            state.occupied = true;
            claim
        };
        Ok(CommandReceiver { claim, queue })
    }
}
impl<C: Send + 'static> CommandSender<C> {
    pub(super) fn send_inner(&self, command: C) -> Result<(), CommandSendError<C>> {
        let _lifecycle = match open(&self.queue.control) {
            Ok(guard) => guard,
            Err(error) => return Err(CommandSendError { error, command }),
        };
        let mut state = lock_queue(&self.queue);
        if matches!(self.queue.capacity, CommandCapacity::Bounded(limit) if state.ready.len() >= limit.get())
        {
            return Err(CommandSendError {
                error: classified_error(ErrorKind::ResourceExhausted, "命令队列已满"),
                command,
            });
        }
        let sequence = state.next_ready;
        let Some(next) = sequence.checked_add(1) else {
            return Err(CommandSendError {
                error: classified_error(ErrorKind::ResourceExhausted, "命令序号耗尽"),
                command,
            });
        };
        state.ready.push_back((sequence, command));
        state.next_ready = next;
        Ok(())
    }
    pub(super) fn clone_inner(&self) -> Self {
        Self {
            queue: self.queue.clone(),
        }
    }
}
impl<C: Send + 'static> CommandReceiver<C> {
    pub(super) fn read_inner(&mut self) -> Result<CommandBatch<'_, C>, EcsError> {
        let end = {
            let _lifecycle = open(&self.queue.control)?;
            lock_queue(&self.queue).next_ready
        };
        Ok(CommandBatch {
            receiver: self,
            end,
        })
    }
    pub(super) fn receiver_drop_inner(&mut self) {
        lock_queue(&self.queue).occupied = false;
    }
}
impl<C: Send + 'static> CommandBatch<'_, C> {
    pub(super) fn next_inner(&mut self) -> Option<C> {
        let _lifecycle = open(&self.receiver.queue.control).ok()?;
        let mut state = lock_queue(&self.receiver.queue);
        if state.ready.front()?.0 >= self.end {
            return None;
        }
        let (_, value) = state.ready.pop_front().expect("已确定存在队首");
        drop(state);
        Some(value)
    }
}

fn closed_error() -> EcsError {
    classified_error(ErrorKind::InvalidState, "命令服务已关闭")
}

fn open(control: &CommandControl) -> Result<RwLockReadGuard<'_, CommandLifecycle>, EcsError> {
    let lifecycle = control.lifecycle.read().map_err(|_| closed_error())?;
    if lifecycle.closed {
        return Err(closed_error());
    }
    Ok(lifecycle)
}

fn lock_queue<C>(queue: &CommandQueue<C>) -> std::sync::MutexGuard<'_, CommandQueueState<C>> {
    queue
        .state
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}
fn typed_queue<C: Send + 'static>(typed: &dyn Any) -> &Arc<CommandQueue<C>> {
    typed
        .downcast_ref::<Arc<CommandQueue<C>>>()
        .expect("命令目录类型一致")
}
fn detach_queue<C: Send + 'static>(typed: &dyn Any) -> Box<dyn Any + Send> {
    let queue = typed_queue::<C>(typed);
    let pending = std::mem::take(&mut lock_queue(queue).ready);
    Box::new(pending)
}
use crate::command::*;
use pi_ecs_types::error::EcsError;

impl super::CommandHub {
    pub(super) fn queue_status_inner<C: Send + 'static>(
        &self,
    ) -> Result<super::CommandQueueStatus, pi_ecs_types::error::EcsError> {
        let queue = self.queue::<C>()?;
        let _lifecycle = open(&queue.control)?;
        let state = lock_queue(&queue);
        Ok(super::CommandQueueStatus {
            ready: !state.ready.is_empty(),
            receiver_claim: state.occupied.then_some(state.last_receiver_claim),
        })
    }
}
impl<C: Send + 'static> super::CommandReceiver<C> {
    pub(super) fn view_inner(&mut self) -> super::CommandRead<'_, C> {
        super::CommandRead { receiver: self }
    }
}

impl super::CommandHub {
    pub(super) fn has_receiver_claims_inner(&self) -> bool {
        self.endpoint
            .queues
            .values()
            .any(|entry| (entry.receiver_claimed)(entry.typed.as_ref()))
    }
}
