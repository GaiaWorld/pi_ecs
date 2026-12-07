//! 按流直接发布通知；旧值由调用方在静止点统一释放。

impl<T> super::NoticeLock<T> {
    pub(super) fn borrow_for_publish_inner(
        &self,
    ) -> (
        std::sync::MutexGuard<'_, ()>,
        std::sync::RwLockWriteGuard<'_, T>,
    ) {
        // The gate contains no data. Only the stream lock protects publication state.
        let publisher = self
            .publishers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let stream = self
            .stream
            .try_write()
            .unwrap_or_else(|_| std::panic::panic_any(super::NoticeWriteConflict));
        (publisher, stream)
    }
}

#[cfg(all(test, not(target_family = "wasm")))]
#[test]
fn notifications_allow_same_stream_readers_and_publish_to_other_streams() {
    use pi_ecs_types::{change_detection::ChangeTick, entity::Entity};
    let mut notices = Notifications {
        subscriptions: pi_slotmap::SlotMap::with_key(),
        components: Vec::new(),
        layouts: vec![Some(std::alloc::Layout::new::<u32>())],
        type_ids: vec![Some(std::any::TypeId::of::<u32>())],
    };
    let id = ComponentId(0);
    let mut first = notices.subscribe(id, NoticeKind::Changed).unwrap();
    let mut second = notices.subscribe(id, NoticeKind::Changed).unwrap();
    let mut added = notices.subscribe(id, NoticeKind::Added).unwrap();
    let tick = ChangeTick::new(std::num::NonZeroU32::MIN);
    notices.append_change(id, NoticeKind::Changed, Entity::default(), tick);

    std::thread::scope(|scope| {
        let mut batch = notices.read(&mut first).unwrap();
        let notices = &notices;
        scope
            .spawn(move || {
                assert_eq!(
                    notices
                        .read(&mut second)
                        .unwrap()
                        .next()
                        .unwrap()
                        .sequence
                        .0,
                    0
                );
                let conflict = std::panic::catch_unwind(|| {
                    notices.append_change(id, NoticeKind::Changed, Entity::default(), tick);
                })
                .unwrap_err();
                assert!(conflict.is::<super::NoticeWriteConflict>());
                notices.append_change(id, NoticeKind::Added, Entity::default(), tick);
            })
            .join()
            .unwrap();
        assert_eq!(batch.next().unwrap().sequence.0, 0);
        assert_eq!(
            notices.read(&mut added).unwrap().next().unwrap().sequence.0,
            0
        );
    });
}
#[cfg(all(test, not(target_family = "wasm")))]
#[test]
fn concurrent_publishers_keep_every_notification_in_sequence() {
    use pi_ecs_types::{
        change_detection::ChangeTick,
        entity::{Entity, KeyData},
    };
    use std::sync::Barrier;

    let mut notices = Notifications {
        subscriptions: pi_slotmap::SlotMap::with_key(),
        components: Vec::new(),
        layouts: vec![Some(std::alloc::Layout::new::<u32>())],
        type_ids: vec![Some(std::any::TypeId::of::<u32>())],
    };
    let id = ComponentId(0);
    let mut reader = notices.subscribe(id, NoticeKind::Changed).unwrap();
    let start = Barrier::new(4);
    std::thread::scope(|scope| {
        for publisher in 0..4 {
            let (notices, start) = (&notices, &start);
            scope.spawn(move || {
                start.wait();
                for item in 0..256 {
                    let entity = Entity::from(KeyData::new(publisher * 256 + item, 1));
                    notices.append_change(id, NoticeKind::Changed, entity, ChangeTick::INITIAL);
                }
            });
        }
    });
    let mut seen = std::collections::HashSet::new();
    for (index, header) in notices.read(&mut reader).unwrap().enumerate() {
        assert_eq!(header.sequence.0, index as u64);
        assert!(seen.insert(header.entity));
    }
    assert_eq!(seen.len(), 1024);
}

#[cfg(test)]
mod removed_lifecycle_batch {
    use super::*;
    use std::{alloc::Layout, any::TypeId, mem::ManuallyDrop, ptr::NonNull};

    struct EmptyWorld(ManuallyDrop<crate::world::World>);
    impl EmptyWorld {
        fn new() -> Self {
            Self(ManuallyDrop::new(crate::world::World::new().unwrap()))
        }
    }
    impl Drop for EmptyWorld {
        fn drop(&mut self) {
            let world = &mut *self.0;
            macro_rules! clear { ($($field:ident),*) => { $(unsafe { std::ptr::drop_in_place(&mut world.$field) };)* }; }
            // 空世界的全部合法字段逐一清理，避免尚未实现的 World::drop。
            clear!(
                tracking,
                binding,
                entities,
                commands,

                resources,
                query_defaults,
                multi_resources,
                pending_destruction,
                entity_nodes,
                partition_count,
                change_tick,
                notifications,
                layout_epoch,
                registry,
                storage,
                access,
                shutdown
            );
        }
    }
    struct Counted(u64, std::sync::Arc<std::sync::atomic::AtomicUsize>);
    impl crate::component::Component for Counted {
        type Access = crate::component::PlainAccess;
    }
    impl Drop for Counted {
        fn drop(&mut self) {
            self.1.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
    }
    // Seam: 真实登记、Notifications::read_removed、release_value。
    #[test]
    fn removed_lifecycle_batch_plain_reads_and_single_release() {
        let mut world = EmptyWorld::new();
        let id = world
            .0
            .registry
            .register_component::<Counted>(crate::component::StoragePolicy::IndependentOnly)
            .unwrap();
        let info = world.0.registry.component(id).unwrap();
        let mut notices = Notifications {
            subscriptions: pi_slotmap::SlotMap::with_key(),
            components: Vec::new(),
            layouts: vec![Some(info.layout)],
            type_ids: vec![Some(info.type_id)],
        };
        let mut reader = notices.subscribe(id, NoticeKind::Removed).unwrap();
        let count = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let mut source = ManuallyDrop::new(Counted(83, count.clone()));
        assert!(
            notices
                .append_removed(id, Default::default(), tick(), unsafe {
                    pi_ecs_storage::ptr::OwningPtr::from_raw(NonNull::from(&mut *source).cast())
                })
                .is_ok()
        );
        assert!(notices.read(&mut reader).is_err());
        assert!(!notices.is_empty(&reader).unwrap());
        {
            let mut batch = notices
                .read_removed::<Counted>(&world.0, &mut reader)
                .unwrap();
            let old = batch.next().unwrap();
            assert_eq!(old.value.0, 83);
            assert_eq!(count.load(std::sync::atomic::Ordering::SeqCst), 0);
            assert!(batch.next().is_none());
        }
        assert!(notices.is_empty(&reader).unwrap());
        let released = unsafe { notices.reclaim_removed_raw() };
        let context = crate::destruction::ReleaseContext {
            world: crate::unsafe_world_cell::UnsafeWorldCell::from_ref(&world.0),
            mode: crate::destruction::ReleaseMode::Normal,
        };
        for (component, pointer) in released {
            unsafe {
                crate::destruction::release_value(
                    &context,
                    world.0.registry.component(component).unwrap(),
                    pi_ecs_storage::ptr::OwningPtr::from_raw(NonNull::new(pointer).unwrap()),
                )
            };
        }
        assert_eq!(count.load(std::sync::atomic::Ordering::SeqCst), 1);
        notices.unsubscribe(reader).unwrap();
        drop(notices);
        assert_eq!(count.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    #[test]
    fn removed_lifecycle_batch_changed_early_stop_and_stream_independence() {
        let mut notices = notifications();
        let mut reader = notices
            .subscribe(ComponentId(0), NoticeKind::Changed)
            .unwrap();
        let added = notices
            .subscribe(ComponentId(0), NoticeKind::Added)
            .unwrap();
        for _ in 0..2 {
            notices.append_change(
                ComponentId(0),
                NoticeKind::Changed,
                Default::default(),
                tick(),
            );
        }
        {
            let mut batch = notices.read(&mut reader).unwrap();
            assert_eq!(batch.next().unwrap().sequence.0, 0);
            notices.append_change(
                ComponentId(0),
                NoticeKind::Added,
                Default::default(),
                tick(),
            );
            assert!(
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| notices.append_change(
                    ComponentId(0),
                    NoticeKind::Changed,
                    Default::default(),
                    tick()
                )))
                .is_err()
            );
        }
        notices.reclaim();
        assert_eq!(
            notices
                .read(&mut reader)
                .unwrap()
                .next()
                .unwrap()
                .sequence
                .0,
            1
        );
        notices.reclaim();
        assert!(notices.is_empty(&reader).unwrap());
        notices.unsubscribe(reader).unwrap();
        notices.unsubscribe(added).unwrap();
        notices.reclaim();
    }

    #[test]
    fn removed_lifecycle_batch_container_two_readers_preserve_nodes_and_counts() {
        use crate::{component::*, entity_container::*, unsafe_world_cell::UnsafeWorldCell};
        let mut world = EmptyWorld::new();
        let id = world
            .0
            .register_component::<EntityList<String>>(StoragePolicy::IndependentOnly)
            .unwrap();
        let info = world.0.registry.component(id).unwrap();
        let mut notices = Notifications {
            subscriptions: pi_slotmap::SlotMap::with_key(),
            components: Vec::new(),
            layouts: vec![Some(info.layout)],
            type_ids: vec![Some(info.type_id)],
        };
        let mut first = notices.subscribe(id, NoticeKind::Removed).unwrap();
        let mut slow = notices.subscribe(id, NoticeKind::Removed).unwrap();
        let entity = world
            .0
            .entities
            .allocate(
                pi_ecs_types::entity::AllocationDomain(0),
                pi_ecs_types::entity::EntityLocation::from_parts(
                    0,
                    0,
                    0,
                    pi_ecs_types::entity::TableId(0),
                    pi_ecs_types::entity::VariantId(0),
                ),
            )
            .unwrap();
        let owner = crate::owned_entity::OwnedEntity {
            entity,
            entities: &world.0.entities,
            pending_destruction: &world.0.pending_destruction,
            access: &world.0.access,
        };
        let mut source = ManuallyDrop::new(EntityList::<String> {
            head: None,
            tail: None,
            len: 0,
            marker: std::marker::PhantomData,
        });
        let mut ticks = crate::resource::ResourceTicks {
            added: tick(),
            changed: tick(),
        };
        let cell = UnsafeWorldCell::from_ref(&world.0);
        unsafe {
            <ListAccess as ComponentPolicy<EntityList<String>>>::write(
                &mut source,
                cell,
                crate::change_detection::ChangeMarker {
                    tick: tick(),
                    target: crate::change_detection::ChangeTarget::Resource(&mut ticks),
                },
            )
        }
        .push_front(owner)
        .ok()
        .unwrap();
        assert!(
            notices
                .append_removed(id, entity, tick(), unsafe {
                    pi_ecs_storage::ptr::OwningPtr::from_raw(NonNull::from(&mut *source).cast())
                })
                .is_ok()
        );
        assert!(
            notices
                .read_removed::<Counted>(&world.0, &mut first)
                .is_err()
        );
        {
            let mut a = notices
                .read_removed::<EntityList<String>>(&world.0, &mut first)
                .unwrap();
            let old = a.next().unwrap();
            assert_eq!(old.value.iter().unwrap().collect::<Vec<_>>(), vec![entity]);
            let mut b = notices
                .read_removed::<EntityList<String>>(&world.0, &mut slow)
                .unwrap();
            let other = b.next().unwrap();
            assert_eq!(other.value.len(), 1);
            assert_eq!(world.0.entities.counts(entity), Some((1, 0)));
            // 两个批次共享同一旧头；不制造无有效责任的 OwningPtr 来测试冲突。
        }
        let released = unsafe { notices.reclaim_removed_raw() };
        assert_eq!(released.len(), 1);
        for (id, pointer) in released {
            unsafe {
                crate::destruction::release_value(
                    &crate::destruction::ReleaseContext {
                        world: cell,
                        mode: crate::destruction::ReleaseMode::Normal,
                    },
                    world.0.registry.component(id).unwrap(),
                    pi_ecs_storage::ptr::OwningPtr::from_raw(NonNull::new(pointer).unwrap()),
                )
            };
        }
        assert_eq!(world.0.entities.counts(entity), Some((0, 0)));
        assert_eq!(world.0.pending_destruction.pending.len(), 1);
        assert_eq!(
            world
                .0
                .entity_nodes
                .get::<EntityList<String>>()
                .links
                .borrow()
                .slots
                .len(),
            0
        );
        assert!(unsafe { notices.reclaim_removed_raw() }.is_empty());
        let stale = NoticeSubscription { id: first.id };
        notices.unsubscribe(first).unwrap();
        let renewed = notices.subscribe(id, NoticeKind::Removed).unwrap();
        assert!(notices.is_empty(&stale).is_err());
        assert!(notices.unsubscribe(stale).is_err());
        notices.unsubscribe(renewed).unwrap();
        notices.unsubscribe(slow).unwrap();
    }

    struct PanicValue {
        number: u64,
        fail: bool,
        calls: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    }
    impl crate::component::Component for PanicValue {
        type Access = crate::component::PlainAccess;
    }
    impl Drop for PanicValue {
        fn drop(&mut self) {
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if self.fail {
                panic!("业务析构失败");
            }
        }
    }
    #[test]
    fn removed_lifecycle_batch_callback_panic_does_not_reinstall_or_free_sources() {
        let mut world = EmptyWorld::new();
        let id = world
            .0
            .registry
            .register_component::<PanicValue>(crate::component::StoragePolicy::IndependentOnly)
            .unwrap();
        let info = world.0.registry.component(id).unwrap();
        let mut notices = Notifications {
            subscriptions: pi_slotmap::SlotMap::with_key(),
            components: Vec::new(),
            layouts: vec![Some(info.layout)],
            type_ids: vec![Some(info.type_id)],
        };
        let reader = notices.subscribe(id, NoticeKind::Removed).unwrap();
        let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        for (number, fail) in [(47, true), (59, false)] {
            let mut source = ManuallyDrop::new(PanicValue {
                number,
                fail,
                calls: calls.clone(),
            });
            assert!(
                notices
                    .append_removed(id, Default::default(), tick(), unsafe {
                        pi_ecs_storage::ptr::OwningPtr::from_raw(NonNull::from(&mut *source).cast())
                    })
                    .is_ok()
            );
        }
        notices.unsubscribe(reader).unwrap();
        let released = unsafe { notices.reclaim_removed_raw() };
        let context = crate::destruction::ReleaseContext {
            world: crate::unsafe_world_cell::UnsafeWorldCell::from_ref(&world.0),
            mode: crate::destruction::ReleaseMode::Normal,
        };
        let release = |pointer: *mut u8| unsafe {
            crate::destruction::release_value(
                &context,
                info,
                pi_ecs_storage::ptr::OwningPtr::from_raw(NonNull::new(pointer).unwrap()),
            )
        };
        let failed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            assert_eq!(unsafe { (*released[1].1.cast::<PanicValue>()).number }, 59);
            release(released[0].1);
        }));
        assert!(failed.is_err());
        // 本 seam 不拥有运行授权；停止标记与未交付责任清理由上层收束入口负责。
        // 测试明确清偿尚未交付的第二份，绝不重试已经调用过的第一份。
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert_eq!(unsafe { (*released[1].1.cast::<PanicValue>()).number }, 59);
        release(released[1].1);
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 2);
        assert!(unsafe { notices.reclaim_removed_raw() }.is_empty());
        drop(notices);
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 2);
        assert_eq!(std::sync::Arc::strong_count(&calls), 1);
    }

    fn notifications() -> Notifications {
        Notifications {
            subscriptions: pi_slotmap::SlotMap::with_key(),
            components: Vec::new(),
            layouts: vec![Some(Layout::new::<u64>())],
            type_ids: vec![Some(TypeId::of::<u64>())],
        }
    }
    fn tick() -> crate::change_detection::ChangeTick {
        crate::change_detection::ChangeTick::new(std::num::NonZeroU32::new(2).unwrap())
    }
    #[test]
    fn removed_lifecycle_batch_slow_reader_and_unsubscribe_retain_all_sources() {
        let mut notices = notifications();
        let first = notices
            .subscribe(ComponentId(0), NoticeKind::Removed)
            .unwrap();
        let second = notices
            .subscribe(ComponentId(0), NoticeKind::Removed)
            .unwrap();
        for n in [17u64, 29] {
            let mut source = ManuallyDrop::new(n);
            assert!(
                notices
                    .append_removed(ComponentId(0), Default::default(), tick(), unsafe {
                        pi_ecs_storage::ptr::OwningPtr::from_raw(NonNull::from(&mut *source).cast())
                    })
                    .is_ok()
            );
        }
        // 未读订阅各自保留责任，注销其中一个不替另一个消费。
        assert!(unsafe { notices.reclaim_removed_raw() }.is_empty());
        notices.unsubscribe(second).unwrap();
        assert!(unsafe { notices.reclaim_removed_raw() }.is_empty());
        notices.unsubscribe(first).unwrap();
        let released = unsafe { notices.reclaim_removed_raw() };
        assert_eq!(released.len(), 2);
        // 所有回调完成前，不对任何来源队列做 shrink/reserve/reuse。
        for (index, (component, pointer)) in released.iter().enumerate() {
            assert_eq!(*component, ComponentId(0));
            assert_eq!(unsafe { pointer.cast::<u64>().read() }, [17, 29][index]);
            assert_eq!(unsafe { released[1].1.cast::<u64>().read() }, 29);
        }
        assert!(unsafe { notices.reclaim_removed_raw() }.is_empty());
        let renewed = notices
            .subscribe(ComponentId(0), NoticeKind::Removed)
            .unwrap();
        assert_eq!(notices.subscriptions.get(renewed.id).unwrap().next.get(), 2);
        notices.unsubscribe(renewed).unwrap();
    }

    // Seam: Notifications::append_removed：无订阅时不消费也不改变来源地址。
    #[test]
    fn removed_lifecycle_batch_unsubscribed_returns_original_pointer() {
        let notices = notifications();
        let mut value = ManuallyDrop::new(73u64);
        let address = NonNull::from(&mut *value).cast();
        let pointer = unsafe { pi_ecs_storage::ptr::OwningPtr::from_raw(address) };
        let returned = notices
            .append_removed(ComponentId(0), Default::default(), tick(), pointer)
            .err()
            .unwrap();
        let raw = unsafe { returned.into_raw() };
        assert_eq!(raw, address.as_ptr());
        assert_eq!(unsafe { raw.cast::<u64>().read() }, 73);
    }
}

use crate::notification::{
    ComponentNoticeStreams, NoticeBatch, NoticeHeader, NoticeKind, NoticeSequence, NoticeStream,
    NoticeStreamRange, NoticeSubscription, RemovedBatch, RemovedNotice, RemovedNoticeStream,
    SubscriptionState,
};
use crate::{component::ComponentId, notification::Notifications};
use pi_ecs_types::error::EcsError;
use std::collections::VecDeque;

fn error(kind: pi_ecs_types::error::ErrorKind, message: &str) -> EcsError {
    pi_ecs_types::error::classified_error(kind, message)
}

fn empty_stream() -> NoticeStream {
    NoticeStream {
        headers: VecDeque::new(),
        range: NoticeStreamRange {
            first: NoticeSequence(0),
            end: NoticeSequence(0),
        },
    }
}

fn empty_component_streams() -> ComponentNoticeStreams {
    ComponentNoticeStreams {
        added: None,
        changed: None,
        removed: None,
    }
}

fn has_subscribers(
    notifications: &Notifications,
    component: ComponentId,
    kind: NoticeKind,
) -> bool {
    notifications
        .subscriptions
        .values()
        .any(|state| state.stream == (component, kind))
}

fn append_header_inner(
    stream: &mut NoticeStream,
    entity: pi_ecs_types::entity::Entity,
    tick: crate::change_detection::ChangeTick,
) -> NoticeSequence {
    let sequence = stream.range.end;
    let next = sequence
        .0
        .checked_add(1)
        .expect("通知序号耗尽，World 必须停止");
    stream.headers.push_back(NoticeHeader {
        entity,
        tick,
        sequence,
    });
    stream.range.end = NoticeSequence(next);
    sequence
}

impl Notifications {
    pub(crate) fn append_change_inner(
        notifications: &Notifications,
        component: ComponentId,
        kind: NoticeKind,
        entity: pi_ecs_types::entity::Entity,
        tick: crate::change_detection::ChangeTick,
    ) {
        if !has_subscribers(notifications, component, kind) {
            return;
        }
        let Some(streams) = notifications.components.get(component.0 as usize) else {
            return;
        };
        let stream = match kind {
            NoticeKind::Added => streams.added.as_ref(),
            NoticeKind::Changed => streams.changed.as_ref(),
            NoticeKind::Removed => panic!("Removed 必须连同旧值发布"),
        };
        let Some(stream) = stream else {
            return;
        };
        let (_publisher, mut stream) = stream.borrow_for_publish();
        if stream.range.end.0 == u64::MAX {
            drop(stream);
            panic!("通知序号耗尽");
        }
        append_header_inner(&mut stream, entity, tick);
    }
}

impl Notifications {
    pub(crate) fn has_removed_inner(notifications: &Notifications, component: ComponentId) -> bool {
        has_subscribers(notifications, component, NoticeKind::Removed)
    }
}

impl Notifications {
    pub(crate) fn append_removed_component_inner<'a>(
        notifications: &Notifications,
        component: ComponentId,
        entity: pi_ecs_types::entity::Entity,
        tick: crate::change_detection::ChangeTick,
        value: pi_ecs_storage::ptr::OwningPtr<'a>,
    ) -> Result<NoticeSequence, pi_ecs_storage::ptr::OwningPtr<'a>> {
        if !has_subscribers(notifications, component, NoticeKind::Removed) {
            return Err(value);
        }
        let stream = notifications.components[component.0 as usize]
            .removed
            .as_ref()
            .expect("Removed 订阅必须有流");
        let (_publisher, mut stream) = stream.borrow_for_publish();
        // Exhaustion leaves the stream untouched and must not poison its lock.
        if stream.end().0 == u64::MAX {
            drop(stream);
            panic!("通知序号耗尽");
        }
        // SAFETY: 来源值与该流的组件布局匹配，且不来自通知缓冲。
        Ok(unsafe { stream.append(entity, tick, value) })
    }
}

impl Notifications {
    pub(crate) fn subscribe_inner(
        notifications: &mut Notifications,
        component: ComponentId,
        kind: NoticeKind,
    ) -> Result<NoticeSubscription, EcsError> {
        let index = component.0 as usize;
        let layout = notifications
            .layouts
            .get(index)
            .copied()
            .flatten()
            .ok_or_else(|| error(pi_ecs_types::error::ErrorKind::InvalidInput, "组件未登记"))?;
        if notifications
            .type_ids
            .get(index)
            .copied()
            .flatten()
            .is_none()
        {
            return Err(error(
                pi_ecs_types::error::ErrorKind::InvalidInput,
                "组件类型未登记",
            ));
        }
        if notifications.components.len() <= index {
            notifications
                .components
                .resize_with(index + 1, empty_component_streams);
        }
        let streams = &mut notifications.components[index];
        let end = match kind {
            NoticeKind::Added => {
                streams
                    .added
                    .get_or_insert_with(|| super::NoticeLock::new(empty_stream()))
                    .get_mut()
                    .range
                    .end
                    .0
            }
            NoticeKind::Changed => {
                streams
                    .changed
                    .get_or_insert_with(|| super::NoticeLock::new(empty_stream()))
                    .get_mut()
                    .range
                    .end
                    .0
            }
            NoticeKind::Removed => {
                streams
                    .removed
                    .get_or_insert_with(|| {
                        // SAFETY: layout 来自组件登记，旧值由 World 清偿。
                        super::NoticeLock::new(unsafe {
                            RemovedNoticeStream::new(layout, NoticeSequence(0))
                        })
                    })
                    .get_mut()
                    .end()
                    .0
            }
        };
        let id = notifications.subscriptions.insert(SubscriptionState {
            stream: (component, kind),
            next: super::NoticeCursor::new(end),
        });
        Ok(NoticeSubscription { id })
    }
}

impl Notifications {
    pub(crate) fn read_inner<'a>(
        notifications: &'a Notifications,
        reader: &'a mut NoticeSubscription,
    ) -> Result<NoticeBatch<'a>, EcsError> {
        let state = notifications.subscriptions.get(reader.id).ok_or_else(|| {
            error(
                pi_ecs_types::error::ErrorKind::InvalidState,
                "通知订阅已失效",
            )
        })?;
        let streams = &notifications.components[state.stream.0.0 as usize];
        let stream = match state.stream.1 {
            NoticeKind::Added => streams.added.as_ref(),
            NoticeKind::Changed => streams.changed.as_ref(),
            NoticeKind::Removed => {
                return Err(error(
                    pi_ecs_types::error::ErrorKind::InvalidInput,
                    "Removed 必须类型化读取",
                ));
            }
        }
        .expect("订阅必须有流")
        .try_borrow()
        .map_err(|_| {
            error(
                pi_ecs_types::error::ErrorKind::InvalidState,
                "通知流借用冲突",
            )
        })?;
        let end = stream.range.end;
        Ok(NoticeBatch {
            notifications,
            reader,
            state,
            stream,
            end,
        })
    }
}

impl Notifications {
    pub(crate) fn unsubscribe_inner(
        notifications: &mut Notifications,
        reader: NoticeSubscription,
    ) -> Result<(), EcsError> {
        notifications
            .subscriptions
            .remove(reader.id)
            .map(|_| ())
            .ok_or_else(|| {
                error(
                    pi_ecs_types::error::ErrorKind::InvalidState,
                    "通知订阅已失效",
                )
            })
    }
}

impl NoticeBatch<'_> {
    pub(crate) fn next_inner(batch: &mut NoticeBatch<'_>) -> Option<NoticeHeader> {
        let next = batch.state.next.get();
        if next >= batch.end.0 {
            return None;
        }
        let index = usize::try_from(
            next.checked_sub(batch.stream.range.first.0)
                .expect("读者落后于保留范围"),
        )
        .expect("通知下标溢出");
        let header = *batch.stream.headers.get(index).expect("通知头缺失");
        batch
            .state
            .next
            .set(next.checked_add(1).expect("通知游标溢出"));
        Some(header)
    }
}

impl Notifications {
    pub(crate) fn read_removed_inner<'a, T: crate::component::Component>(
        notifications: &'a Notifications,
        world: &'a crate::world::World,
        reader: &'a mut NoticeSubscription,
    ) -> Result<RemovedBatch<'a, T>, EcsError> {
        let state = notifications.subscriptions.get(reader.id).ok_or_else(|| {
            error(
                pi_ecs_types::error::ErrorKind::InvalidState,
                "通知订阅已失效",
            )
        })?;
        let index = state.stream.0.0 as usize;
        if state.stream.1 != NoticeKind::Removed
            || notifications.type_ids.get(index).copied().flatten()
                != Some(std::any::TypeId::of::<T>())
        {
            return Err(error(
                pi_ecs_types::error::ErrorKind::InvalidInput,
                "Removed 订阅类型不匹配",
            ));
        }
        let stream = notifications.components[index]
            .removed
            .as_ref()
            .expect("订阅必须有流")
            .try_borrow()
            .map_err(|_| {
                error(
                    pi_ecs_types::error::ErrorKind::InvalidState,
                    "通知流借用冲突",
                )
            })?;
        let end = stream.end();
        Ok(RemovedBatch {
            notifications,
            reader,
            state,
            end,
            stream,
            world: crate::unsafe_world_cell::UnsafeWorldCell::from_ref(world),
            marker: std::marker::PhantomData,
        })
    }
}

impl<T: crate::component::Component> RemovedBatch<'_, T> {
    pub(crate) fn removed_next_inner<'a>(
        batch: &'a mut RemovedBatch<'_, T>,
    ) -> Option<RemovedNotice<'a, T>> {
        let next = batch.state.next.get();
        if next >= batch.end.0 {
            return None;
        }
        let (header, pointer) = batch
            .stream
            .get(NoticeSequence(next))
            .expect("Removed 通知缺失");
        // SAFETY: 登记 TypeId 已验证，守卫保活不可变旧值；world 短借同一批次。
        let value = unsafe {
            <T::Access as crate::component::ComponentPolicy<T>>::read_removed(
                pointer.as_non_null().cast::<T>().as_ref(),
                batch.world.reborrow(),
            )
        };
        batch
            .state
            .next
            .set(next.checked_add(1).expect("通知游标溢出"));
        Some(RemovedNotice { header, value })
    }
}

impl Notifications {
    pub(crate) fn reclaim_inner(notifications: &mut Notifications) {
        for index in 0..notifications.components.len() {
            let component = ComponentId(u32::try_from(index).expect("组件编号溢出"));
            let added = minimum_reader(notifications, component, NoticeKind::Added);
            let changed = minimum_reader(notifications, component, NoticeKind::Changed);
            let streams = &mut notifications.components[index];
            if let Some(stream) = streams.added.as_mut() {
                reclaim_headers(stream.get_mut(), added);
            }
            if let Some(stream) = streams.changed.as_mut() {
                reclaim_headers(stream.get_mut(), changed);
            }
        }
    }
}

fn minimum_reader(
    notifications: &Notifications,
    component: ComponentId,
    kind: NoticeKind,
) -> Option<u64> {
    notifications
        .subscriptions
        .values()
        .filter(|state| state.stream == (component, kind))
        .map(|state| state.next.get())
        .min()
}

fn reclaim_headers(stream: &mut NoticeStream, minimum: Option<u64>) {
    let target = minimum
        .unwrap_or(stream.range.end.0)
        .min(stream.range.end.0);
    let mut first = stream.range.first.0;
    while first < target {
        if stream.headers.pop_front().is_none() {
            break;
        }
        first += 1;
    }
    stream.range.first = NoticeSequence(first);
}

impl Notifications {
    pub(crate) fn is_empty_inner(
        notifications: &Notifications,
        reader: &NoticeSubscription,
    ) -> Result<bool, EcsError> {
        let (state, end) = notifications.published_tail(reader)?;
        Ok(state.next.get() >= end)
    }

    fn published_tail(
        &self,
        reader: &NoticeSubscription,
    ) -> Result<(&SubscriptionState, u64), EcsError> {
        let state = self.subscriptions.get(reader.id).ok_or_else(|| {
            error(
                pi_ecs_types::error::ErrorKind::InvalidState,
                "通知订阅已失效",
            )
        })?;
        let streams = &self.components[state.stream.0.0 as usize];
        let end = match state.stream.1 {
            NoticeKind::Added => streams
                .added
                .as_ref()
                .expect("订阅必须有流")
                .try_borrow()
                .map(|s| s.range.end.0)
                .map_err(|_| ()),
            NoticeKind::Changed => streams
                .changed
                .as_ref()
                .expect("订阅必须有流")
                .try_borrow()
                .map(|s| s.range.end.0)
                .map_err(|_| ()),
            NoticeKind::Removed => streams
                .removed
                .as_ref()
                .expect("订阅必须有流")
                .try_borrow()
                .map(|s| s.end().0)
                .map_err(|_| ()),
        }
        .map_err(|_| {
            error(
                pi_ecs_types::error::ErrorKind::InvalidState,
                "通知流借用冲突",
            )
        })?;
        Ok((state, end))
    }
}
impl Notifications {
    pub(crate) fn reclaim_removed_raw_inner(
        notifications: &mut Notifications,
    ) -> Vec<(ComponentId, *mut u8)> {
        // 分配在撤销首份责任前完成；pop 不搬移、不收缩任何来源分配。
        let count = notifications
            .components
            .iter_mut()
            .filter_map(|streams| streams.removed.as_mut())
            .map(|stream| stream.get_mut().len())
            .try_fold(0usize, |total, len| total.checked_add(len))
            .expect("通知回收数量溢出");
        let mut released = Vec::with_capacity(count);
        for index in 0..notifications.components.len() {
            let component = ComponentId(u32::try_from(index).expect("组件编号溢出"));
            let minimum = minimum_reader(notifications, component, NoticeKind::Removed);
            let Some(stream) = notifications.components[index].removed.as_mut() else {
                continue;
            };
            let stream = stream.get_mut();
            let target = minimum.map(NoticeSequence).unwrap_or_else(|| stream.end());
            while let Some(value) = stream.pop_before(target) {
                // SAFETY: unsafe 调用者保活全部来源分配，接收全部唯一责任。
                released.push((component, unsafe { value.into_raw() }));
            }
        }
        released
    }
}
impl Notifications {
    pub(super) fn acknowledge_published_inner(
        &self,
        _reader: &mut NoticeSubscription,
    ) -> Result<bool, EcsError> {
        let (state, end) = self.published_tail(_reader)?;
        if state.next.get() >= end {
            return Ok(false);
        }
        state.next.set(end);
        Ok(true)
    }
}
