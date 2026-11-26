//! 命令服务配对芯；类型化队列与短借生命周期。
use pi_ecs_types::error::{classified_error, ErrorKind};
use std::{
    any::{Any, TypeId},
    collections::{HashMap, VecDeque},
    sync::RwLockReadGuard,
};

impl CommandHub {
    pub(super) fn new_inner() -> Result<Self, EcsError> {
        // 全进程分配，跨 线程也不复用服务身份；最大值保留为耗尽哨兵。
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let identity = NEXT
            .fetch_update(
                std::sync::atomic::Ordering::Relaxed,
                std::sync::atomic::Ordering::Relaxed,
                |id| id.checked_add(1),
            )
            .map_err(|_| classified_error(ErrorKind::ResourceExhausted, "命令服务身份耗尽"))?;
        Ok(Self {
            endpoint: CommandEndpoint {
                control: Arc::new(CommandControl {
                    identity,
                    lifecycle: RwLock::new(CommandLifecycle {
                        closed: false,
                        now: SimulationTick(0),
                    }),
                }),
                queues: HashMap::new(),
                next_queue: 1,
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
        let now = open(&self.endpoint.control)?.now;
        if let Some(entry) = self.endpoint.queues.get(&TypeId::of::<C>()) {
            let queue = typed_queue::<C>(entry.typed.as_ref());
            return if queue.capacity == capacity {
                Ok(())
            } else {
                Err(classified_error(ErrorKind::InvalidInput, "队列容量不一致"))
            };
        }
        let next = self
            .endpoint
            .next_queue
            .checked_add(1)
            .ok_or_else(|| classified_error(ErrorKind::ResourceExhausted, "队列身份耗尽"))?;
        let queue = Arc::new(CommandQueue::<C> {
            control: self.endpoint.control.clone(),
            identity: self.endpoint.next_queue,
            capacity,
            state: Mutex::new(CommandQueueState {
                pending: HashMap::new(),
                ready: VecDeque::new(),
                timer: pi_cancel_timer::Timer::new(now.0),
                next_command: 1,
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
                advance: advance_queue::<C>,
                detach: detach_queue::<C>,
            },
        );
        self.endpoint.next_queue = next;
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
    pub(super) fn advance_inner(&mut self, now: SimulationTick) -> Result<(), EcsError> {
        let mut lifecycle = self
            .endpoint
            .control
            .lifecycle
            .write()
            .map_err(|_| closed_error())?;
        if lifecycle.closed {
            return Err(closed_error());
        }
        if now < lifecycle.now {
            return Err(classified_error(
                ErrorKind::InvalidInput,
                "模拟时间不能倒退",
            ));
        }
        // 在跨队列推进期间保持撤销态；内部 panic 无法重新开放服务。
        lifecycle.closed = true;
        for entry in self.endpoint.queues.values() {
            (entry.advance)(entry.typed.as_ref(), now);
        }
        lifecycle.now = now;
        lifecycle.closed = false;
        Ok(())
    }
}
impl<C: Send + 'static> CommandSender<C> {
    pub(super) fn send_inner(&self, command: C) -> Result<(), CommandSendError<C>> {
        let _lifecycle = match open(&self.queue.control) {
            Ok(guard) => guard,
            Err(error) => return Err(CommandSendError { error, command }),
        };
        let mut state = lock_queue(&self.queue);
        if let Err(error) = prepare_receive(&self.queue, &mut state) {
            drop(state);
            return Err(CommandSendError { error, command });
        }
        let id = state.next_command;
        state.next_command += 1;
        state.pending.insert(
            id,
            CommandEntry {
                value: command,
                timer_key: None,
            },
        );
        publish_ready(&mut state, id);
        Ok(())
    }
    pub(super) fn schedule_inner(
        &self,
        deadline: SimulationTick,
        command: C,
    ) -> Result<TimerKey, CommandSendError<C>> {
        let lifecycle = match open(&self.queue.control) {
            Ok(guard) => guard,
            Err(error) => return Err(CommandSendError { error, command }),
        };
        let mut state = lock_queue(&self.queue);
        if let Err(error) = prepare_receive(&self.queue, &mut state) {
            drop(state);
            return Err(CommandSendError { error, command });
        }
        let id = state.next_command;
        let timer_key = if deadline > lifecycle.now {
            Some(state.timer.schedule_at(deadline.0, id))
        } else {
            None
        };
        state.next_command += 1;
        state.pending.insert(
            id,
            CommandEntry {
                value: command,
                timer_key,
            },
        );
        if timer_key.is_none() {
            publish_ready(&mut state, id);
        }
        Ok(TimerKey {
            owner: owner(&self.queue),
            slot: id,
        })
    }
    pub(super) fn cancel_inner(&self, key: TimerKey) -> Result<bool, EcsError> {
        let lifecycle = open(&self.queue.control)?;
        if key.owner != owner(&self.queue) {
            return Ok(false);
        }
        let removed = {
            let mut state = lock_queue(&self.queue);
            let Some(timer_key) = state
                .pending
                .get(&key.slot)
                .and_then(|entry| entry.timer_key)
            else {
                return Ok(false);
            };
            let id = state.timer.cancel(timer_key).expect("延迟索引存在");
            assert_eq!(id, key.slot, "取消键对应唯一命令");
            state.pending.remove(&id)
        };
        // Neither the queue lock nor the lifecycle gate may span a user destructor.
        drop(lifecycle);
        drop(removed);
        Ok(true)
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
        let (_, id) = state.ready.pop_front().expect("就绪头存在");
        let entry = state.pending.remove(&id).expect("就绪命令唯一拥有");
        drop(state);
        Some(entry.value)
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
    let pending = {
        let mut state = lock_queue(&queue);
        state.ready.clear();
        // timer 仅含索引；清空后再在短借外释放唯一 payload。
        state.timer = pi_cancel_timer::Timer::new(0);
        std::mem::take(&mut state.pending)
    };
    Box::new(pending)
}
fn advance_queue<C: Send + 'static>(typed: &dyn Any, now: SimulationTick) {
    let queue = typed_queue::<C>(typed);
    let mut state = lock_queue(&queue);
    while let Some(id) = state.timer.pop(now.0) {
        state
            .pending
            .get_mut(&id)
            .expect("延迟命令唯一拥有")
            .timer_key = None;
        publish_ready(&mut state, id);
    }
}
fn owner<C>(queue: &CommandQueue<C>) -> u128 {
    (u128::from(queue.control.identity) << 64) | u128::from(queue.identity)
}
fn prepare_receive<C>(
    queue: &CommandQueue<C>,
    state: &mut CommandQueueState<C>,
) -> Result<(), EcsError> {
    let exhausted = || classified_error(ErrorKind::ResourceExhausted, "命令容量或序号耗尽");
    if let CommandCapacity::Bounded(limit) = queue.capacity {
        if state.pending.len() >= limit.get() {
            return Err(exhausted());
        }
    }
    state.next_command.checked_add(1).ok_or_else(exhausted)?;
    let total = state.pending.len().checked_add(1).ok_or_else(exhausted)?;
    // 保守覆盖全部未消费项未来显现，已显现项无需再次分配序号。
    let delayed = state.pending.len() - state.ready.len();
    let future = u64::try_from(delayed)
        .ok()
        .and_then(|n| n.checked_add(1))
        .ok_or_else(exhausted)?;
    state.next_ready.checked_add(future).ok_or_else(exhausted)?;
    state.ready.reserve(total - state.ready.len());
    state.pending.reserve(1);
    Ok(())
}
fn publish_ready<C>(state: &mut CommandQueueState<C>, id: u64) {
    let sequence = state.next_ready;
    state.next_ready = sequence.checked_add(1).expect("接收时预留就绪序号");
    state.ready.push_back((sequence, id));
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
