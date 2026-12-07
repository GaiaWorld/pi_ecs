use crate::structural_change::{IncompleteRemoval, RemovalGuard, UnpublishedBundle};
#[cfg(test)]
mod caught_notification_panics {
    use crate::{
        bundle::ComponentValue,
        component::{Component, PlainAccess, StoragePolicy},
        notification::NoticeKind,
        world::World,
    };
    use pi_ecs_types::{
        entity::AllocationDomain,
        error::{ErrorKind, prelude::ErrorInspectExt},
    };
    use std::{
        panic::{AssertUnwindSafe, catch_unwind},
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        },
    };

    struct Value(Arc<AtomicUsize>);
    impl Component for Value {
        type Access = PlainAccess;
    }
    impl Drop for Value {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::Relaxed);
        }
    }

    fn assert_notice_conflict(result: std::thread::Result<()>) {
        let payload = result.expect_err("the real Changed append must panic");
        assert!(payload.is::<crate::notification::NoticeWriteConflict>());
    }

    #[test]
    fn scope_stays_stopped_after_catching_insert_notification_panic() {
        let drops = Arc::new(AtomicUsize::new(0));
        let mut world = World::new().unwrap();
        let id = world
            .register_component::<Value>(StoragePolicy::IndependentOnly)
            .unwrap();
        world.finish_registration().unwrap();
        let mut added = world.subscribe_notice(id, NoticeKind::Added).unwrap();
        let changed = world.subscribe_notice(id, NoticeKind::Changed).unwrap();
        world
            .entity_scope(|scope| {
                // SAFETY: the cell is Scope's exclusive root. Only the disjoint notification
                // directory is projected; the temporary guard ends before returning to World.
                let notices = unsafe { &(*scope.world.pointer.as_ptr()).notifications };
                let conflict = notices.components[id.0 as usize]
                    .changed
                    .as_ref()
                    .unwrap()
                    .borrow();
                let panic = catch_unwind(AssertUnwindSafe(|| {
                    let _ = scope.insert(AllocationDomain(0), ComponentValue(Value(drops.clone())));
                }));
                drop(conflict);
                assert_notice_conflict(panic);
                let entity = notices.read(&mut added).unwrap().next().unwrap().entity;
                assert_eq!(scope.entities.counts(entity), Some((0, 0)));
                assert_eq!(
                    drops.load(Ordering::Relaxed),
                    0,
                    "the installed row still owns the value"
                );
                let read = scope.get::<Value>(entity);
                assert!(
                    matches!(read, Err(error) if error.current_kind() == &ErrorKind::InvalidState)
                );
                let next = scope.insert(AllocationDomain(0), ());
                assert!(
                    matches!(next, Err(error) if error.current_kind() == &ErrorKind::InvalidState)
                );
                Ok(())
            })
            .unwrap();
        assert!(world.is_stopped());
        assert!(
            world
                .entity_scope::<()>(|_| panic!("stopped scope reopened"))
                .is_err()
        );
        world.unsubscribe_notice(added).unwrap();
        world.unsubscribe_notice(changed).unwrap();
        world.close().unwrap();
        assert_eq!(drops.load(Ordering::Relaxed), 1);
    }

    fn tracked_value() -> (
        World,
        crate::component::ComponentId,
        pi_ecs_types::entity::Entity,
        Arc<AtomicUsize>,
    ) {
        let drops = Arc::new(AtomicUsize::new(0));
        let mut world = World::new().unwrap();
        let id = world
            .register_component::<Value>(StoragePolicy::IndependentOnly)
            .unwrap();
        world.register_resource::<u32>().unwrap();
        world.insert_resource(42_u32).unwrap();
        world.finish_registration().unwrap();
        world.subscribe_notice(id, NoticeKind::Changed).unwrap();
        world.apply_tracking().unwrap();
        let entity = world
            .entity_scope(|scope| {
                Ok(scope
                    .insert(AllocationDomain(0), ComponentValue(Value(drops.clone())))?
                    .forget())
            })
            .unwrap();
        (world, id, entity, drops)
    }

    #[test]
    fn scope_stays_stopped_after_catching_mut_notification_panic() {
        let (mut world, id, entity, drops) = tracked_value();
        world.entity_scope(|scope| {
            let held = scope.try_acquire(entity)?;
            // SAFETY: only the notification field is projected from the Scope root;
            // neither the point write nor any other access takes this field exclusively.
            let notices = unsafe { &(*scope.world.pointer.as_ptr()).notifications };
            let conflict = notices.components[id.0 as usize].changed.as_ref().unwrap().borrow();
            let panic = catch_unwind(AssertUnwindSafe(|| {
                let mut value = scope.get_mut::<Value>(entity).unwrap().unwrap();
                let _ = &mut *value;
            }));
            drop(conflict);
            assert_notice_conflict(panic);
            assert!(matches!(scope.get::<Value>(entity), Err(error) if error.current_kind() == &ErrorKind::InvalidState));
            assert!(matches!(scope.get_mut::<Value>(entity), Err(error) if error.current_kind() == &ErrorKind::InvalidState));
            assert!(scope.try_acquire(entity).is_err());
            assert!(held.try_clone().is_err());
            drop(held);
            Ok(())
        }).unwrap();
        assert!(world.is_stopped());
        assert!(
            world
                .entity_scope::<()>(|_| panic!("stopped scope reopened"))
                .is_err()
        );
        assert_eq!(drops.load(Ordering::Relaxed), 0);
        world.close().unwrap();
        assert_eq!(drops.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn entity_scope_stays_stopped_after_catching_mut_notification_panic() {
        for via_query in [true, false] {
            let (mut world, id, entity, drops) = tracked_value();
            world.entity_scope(|scope| {
                // Leave only the RefCell
                // borrow flag, then reconstruct the cell from the same stream before
                // asserting or returning; no reference overlaps the mutable reborrow.
                let stream = &mut unsafe { &mut (*scope.world.pointer.as_ptr()).notifications.components }[id.0 as usize].changed;
                std::mem::forget(stream.as_ref().unwrap().borrow());
                let panic = catch_unwind(AssertUnwindSafe(|| {
                    let mut value = if via_query {
                        scope.query::<&mut Value>(entity).unwrap()
                    } else {
                        scope.get_mut::<Value>(entity).unwrap().unwrap()
                    };
                    value.set_changed();
                }));
                let stream = &mut unsafe { &mut (*scope.world.pointer.as_ptr()).notifications.components }[id.0 as usize].changed;
                *stream = Some(crate::notification::NoticeLock::new(
                    stream.take().unwrap().into_inner(),
                ));
                assert_notice_conflict(panic);
                let refused = scope.query::<&Value>(entity);
                assert!(matches!(refused, Err(error) if error.current_kind() == &ErrorKind::InvalidState), "via_query={via_query}");
                assert!(scope.get::<Value>(entity).is_err());
                Ok(())
            }).unwrap();
            assert!(world.is_stopped());
            assert!(world.write().is_err());
            assert_eq!(drops.load(Ordering::Relaxed), 0);
            world.close().unwrap();
            assert_eq!(drops.load(Ordering::Relaxed), 1);
        }
    }
}

#[cfg(test)]
mod host_registry_resource_batch {
    use crate::{
        component::{Component, PlainAccess, StoragePolicy},
        world::World,
    };
    struct Value;
    impl Component for Value {
        type Access = PlainAccess;
    }
    struct NewType;
    impl Component for NewType {
        type Access = PlainAccess;
    }
    // Seam: 宿主通知订阅只能 Idle 新增，停止态仍可清偿已有独立订阅。
    #[test]
    fn rc_host_notice_idle_registration_and_stopped_cleanup() {
        use crate::notification::NoticeKind;
        let mut world = World::new().unwrap();
        let id = world
            .register_component::<Value>(StoragePolicy::IndependentOnly)
            .unwrap();
        world.finish_registration().unwrap();
        let before = world.read_change_tick();
        let first = world.subscribe_notice(id, NoticeKind::Removed).unwrap();
        let second = world.subscribe_notice(id, NoticeKind::Removed).unwrap();
        assert!(
            world
                .subscribe_notice(crate::component::ComponentId(u32::MAX), NoticeKind::Removed)
                .is_err()
        );
        world.unsubscribe_notice(first).unwrap();
        assert!(world.notifications().is_empty(&second).unwrap());
        world
            .schedule_scope(|world| {
                assert!(world.subscribe_notice(id, NoticeKind::Removed).is_err());
                Ok(())
            })
            .unwrap();
        assert_eq!(world.read_change_tick(), before);
        assert!(
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let _ = world.schedule_scope::<()>(|_| panic!("stop"));
            }))
            .is_err()
        );
        assert!(world.subscribe_notice(id, NoticeKind::Removed).is_err());
        world.unsubscribe_notice(second).unwrap();
        assert!(world.is_stopped());
        world.close().unwrap();
        assert!(world.subscribe_notice(id, NoticeKind::Removed).is_err());
    }
    // Seam: 重复低编号登记不能撤销后登记类型的通知布局或订阅。
    #[test]
    fn host_registry_resource_batch_repeat_preserves_other_types() {
        let mut world = World::new().unwrap();
        let first = world
            .register_component::<Value>(StoragePolicy::TableEligible)
            .unwrap();
        let second = world
            .register_component::<NewType>(StoragePolicy::IndependentOnly)
            .unwrap();
        let reader = world
            .notifications
            .subscribe(second, crate::notification::NoticeKind::Removed)
            .unwrap();
        assert_eq!(
            world
                .register_component::<Value>(StoragePolicy::TableEligible)
                .unwrap(),
            first
        );
        world.notifications.unsubscribe(reader).unwrap();
        let reader = world
            .notifications
            .subscribe(second, crate::notification::NoticeKind::Removed)
            .unwrap();
        world.notifications.unsubscribe(reader).unwrap();
        world.finish_registration().unwrap();
        assert_eq!(
            world.component_info(second).unwrap().type_id,
            std::any::TypeId::of::<NewType>()
        );
    }
    // Seam: World 公开登记、冻结及声明目录；直接通知接口校验布局目录。
    #[test]
    fn host_registry_resource_batch_component_registration_and_freeze() {
        let mut world = World::new().unwrap();
        let id = world
            .register_component::<Value>(StoragePolicy::TableEligible)
            .unwrap();
        assert!(world.table_layouts().is_err());
        assert!(world.archetypes().is_err());
        assert_eq!(
            world.component_info(id).unwrap().type_id,
            std::any::TypeId::of::<Value>()
        );
        assert_eq!(
            world
                .register_component::<Value>(StoragePolicy::TableEligible)
                .unwrap(),
            id
        );
        assert!(
            world
                .register_component::<Value>(StoragePolicy::IndependentOnly)
                .is_err()
        );
        let table = world.register_table(&[id]).unwrap();
        let reader = world
            .notifications
            .subscribe(id, crate::notification::NoticeKind::Removed)
            .unwrap();
        world.notifications.unsubscribe(reader).unwrap();
        world.finish_registration().unwrap();
        world.finish_registration().unwrap();
        assert_eq!(world.table_layouts().unwrap().len(), 2);
        assert_eq!(world.archetypes().unwrap().len(), 2);
        assert!(world.table_layout(table).is_some());
        assert_eq!(
            world
                .register_component::<Value>(StoragePolicy::TableEligible)
                .unwrap(),
            id
        );
        assert!(
            world
                .register_component::<Value>(StoragePolicy::IndependentOnly)
                .is_err()
        );
        assert!(
            world
                .register_component::<NewType>(StoragePolicy::TableEligible)
                .is_err()
        );
        world.close().unwrap();
        assert!(
            world
                .register_component::<Value>(StoragePolicy::TableEligible)
                .is_err()
        );
        assert!(world.finish_registration().is_err());
    }
}
impl World {
    pub(super) fn subscribe_notice_inner(
        &mut self,
        _component: crate::component::ComponentId,
        _kind: crate::notification::NoticeKind,
    ) -> Result<crate::notification::NoticeSubscription, EcsError> {
        let mode = self.access.mode.get();
        let idle = matches!(mode, crate::world::AccessMode::Idle);
        if !idle || self.shutdown != crate::shutdown::ShutdownState::Open {
            return Err(pi_ecs_types::error::classified_error(
                pi_ecs_types::error::ErrorKind::InvalidState,
                "宿主通知登记要求开放的 Idle World",
            ));
        }
        self.notifications.subscribe(_component, _kind)
    }
    pub(super) fn unsubscribe_notice_inner(
        &mut self,
        _subscription: crate::notification::NoticeSubscription,
    ) -> Result<(), EcsError> {
        let mode = self.access.mode.get();
        let quiescent = matches!(
            mode,
            crate::world::AccessMode::Idle | crate::world::AccessMode::Stopped
        );
        if !quiescent || self.shutdown != crate::shutdown::ShutdownState::Open {
            return Err(pi_ecs_types::error::classified_error(
                pi_ecs_types::error::ErrorKind::InvalidState,
                "宿主通知注销要求开放的 Idle/Stopped World",
            ));
        }
        self.notifications.unsubscribe(_subscription)
    }
}
impl World {
    pub(super) fn allocate_identity_inner() -> Result<super::WorldBinding, EcsError> {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT_ID: AtomicU64 = AtomicU64::new(1);
        NEXT_ID
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |next| {
                next.checked_add(1)
            })
            .map(super::WorldBinding)
            .map_err(|_| {
                pi_ecs_types::error::classified_error(
                    pi_ecs_types::error::ErrorKind::ResourceExhausted,
                    "World 身份已永久耗尽",
                )
            })
    }
    pub(crate) fn entity_scope_inner<R>(
        world: &mut World,
        run: impl for<'s> FnOnce(&mut crate::entity_scope::EntityScope<'s>) -> Result<R, EcsError>,
    ) -> Result<R, EcsError> {
        use pi_ecs_types::error::{ErrorKind, classified_error};
        {
            use crate::entity_scope::EntityScope;
            host_idle(world)?;
            if !world.registry.frozen || world.storage.is_none() {
                return Err(classified_error(
                    ErrorKind::InvalidState,
                    "实体作用域要求冻结存储",
                ));
            }
            Self::with_maintenance(world, false, |world| {
                let root = world.pointer.as_ptr();
                // SAFETY: the outer maintenance guard holds the exclusive World source.
                let (access, entities, pending_destruction) = unsafe {
                    (
                        &(*root).access,
                        &(*root).entities,
                        &(*root).pending_destruction,
                    )
                };
                // Ordinary operation errors still complete the maintenance guard.
                Ok(run(&mut EntityScope {
                    entities,
                    pending_destruction,
                    world,
                    access,
                    point_declaration: None,
                }))
            })?
        }
    }
}
impl World {
    pub(super) fn insert_from_system_inner<'w, B: crate::bundle::Bundle>(
        access: &crate::access::RunAccess<'w>,
        partition: pi_ecs_types::entity::PartitionId,
        ordered_components: &[ComponentId],
        tick: crate::change_detection::ChangeTick,
        values: B,
    ) -> Result<crate::owned_entity::OwnedEntity<'w>, EcsError> {
        let cell = access.world_cell();
        // SAFETY: bind_insert checked this mutable leaf against the frozen state. The
        // running system excludes other structural and entity views for this call.
        unsafe {
            install_insert(
                cell,
                pi_ecs_types::entity::AllocationDomain(partition.0),
                Some(ordered_components),
                Some(tick),
                None,
                values,
            )
        }
    }
}

impl World {
    pub(super) unsafe fn install_insert_inner<'w, B: crate::bundle::Bundle>(
        cell: crate::unsafe_world_cell::UnsafeWorldCell<'w>,
        domain: pi_ecs_types::entity::AllocationDomain,
        authorized: Option<&[ComponentId]>,
        system_tick: Option<crate::change_detection::ChangeTick>,
        values: B,
    ) -> Result<crate::owned_entity::OwnedEntity<'w>, EcsError> {
        unsafe { install_insert(cell, domain, authorized, system_tick, None, values) }
    }
}

unsafe fn install_insert<'w, B: crate::bundle::Bundle>(
    world: crate::unsafe_world_cell::UnsafeWorldCell<'w>,
    domain: pi_ecs_types::entity::AllocationDomain,
    authorized: Option<&[ComponentId]>,
    system_tick: Option<crate::change_detection::ChangeTick>,
    target: Option<ArchetypeId>,
    values: B,
) -> Result<crate::owned_entity::OwnedEntity<'w>, EcsError> {
    use crate::{
        archetype::ComponentStorage,
        bundle::{BundleContext, BundleWriter},
        change_detection::ChangeTick,
        owned_entity::OwnedEntity,
        world::AccessMode,
    };
    use pi_ecs_types::error::{ErrorKind, classified_error};
    let raw = world.pointer.as_ptr();
    let host = system_tick.is_none();
    let expected_mode = if host {
        AccessMode::Maintaining
    } else {
        AccessMode::Running
    };
    // SAFETY: the caller supplies append authority and excludes conflicting
    // maintenance and scans. Only this insertion can initialize its fresh slots.
    unsafe {
        let access = &*std::ptr::addr_of!((*raw).access);
        if access.mode.get() != expected_mode {
            return Err(classified_error(
                ErrorKind::InvalidState,
                "创建实体门禁状态无效",
            ));
        }
        if domain.0 as usize >= (*raw).partition_count {
            return Err(classified_error(ErrorKind::InvalidInput, "出生分区无效"));
        }
        let registry = &*std::ptr::addr_of!((*raw).registry);
        let input_types = B::component_types();
        let resolved;
        let components = if let Some(ordered) = authorized {
            if input_types.len() != ordered.len()
                || input_types.iter().zip(ordered).any(|(ty, &id)| {
                    registry
                        .component(id)
                        .is_none_or(|info| info.type_id != *ty)
                })
            {
                return Err(classified_error(
                    ErrorKind::InvalidInput,
                    "Bundle 与 Insert 授权有序清单不一致",
                ));
            }
            ordered
        } else {
            resolved =
                input_types
                    .iter()
                    .map(|ty| {
                        registry.component_ids.get(ty).copied().ok_or_else(|| {
                            classified_error(ErrorKind::NotFound, "Bundle 组件未登记")
                        })
                    })
                    .collect::<Result<Vec<_>, _>>()?;
            resolved.as_slice()
        };
        let entities = &*std::ptr::addr_of!((*raw).entities);
        let pending = &*std::ptr::addr_of!((*raw).pending_destruction);
        values.validate(&BundleContext {
            entities,
            pending,
            access,
        })?;
        if host {
            World::maintain_change_ticks(raw);
        }
        let storage = (&*std::ptr::addr_of!((*raw).storage))
            .as_ref()
            .ok_or_else(|| classified_error(ErrorKind::InvalidState, "创建实体要求冻结存储"))?;
        let plan = if target.is_none() {
            Some(registry.plan_archetype(storage, components)?)
        } else {
            None
        };
        let mut archetype = target
            .or_else(|| plan.as_ref().map(|plan| plan.id))
            .expect("创建缺少目标原型");
        let tick = match system_tick {
            Some(tick) => tick,
            None => (*raw).change_tick.next(),
        };
        let target = plan
            .as_ref()
            .and_then(|plan| plan.archetype.as_ref())
            .or_else(|| storage.archetype(archetype).map(Archetype::layout))
            .expect("目标原型缺失");
        let mut slots = Vec::with_capacity(components.len());
        let mut layouts = Vec::with_capacity(components.len());
        let mut types = Vec::with_capacity(components.len());
        for &id in components {
            let info = registry.component(id).expect("组件登记缺失");
            slots.push((
                id,
                target.storage_of(id).expect("原型缺失 Bundle 组件"),
                info.tracking,
            ));
            layouts.push(info.layout);
            types.push(info.type_id);
        }
        // Declared before the value guard so unwinding releases values before
        // completing either row as a hole.
        let mut rows;
        let entity = entities.allocate(domain, EntityLocation::NULL)?;
        let mut install = UnpublishedBundle {
            world,
            provisional_entity: Some(entity),
            slots: Vec::with_capacity(slots.len()),
            written: 0,
        };
        // Independent slots are prepared before claiming the shared table rows.
        let prepared = (|| {
            let mut independent = Vec::new();
            for &(id, source, _) in &slots {
                if matches!(source, ComponentStorage::Independent) {
                    independent.push(storage.claim_independent_insert(id, entity)?);
                }
            }
            if let Some(plan) = plan {
                archetype = registry.publish_archetype(storage, plan)?;
            }
            Ok((storage.claim_insert_rows(archetype)?, independent))
        })();
        let independent;
        (rows, independent) = match prepared {
            Ok(prepared) => prepared,
            Err(error) => {
                unsafe { entities.discard_unpublished_insert(entity) };
                install.provisional_entity = None;
                return Err(error);
            }
        };
        let row = rows.row();
        let member = rows.member();
        let location = EntityLocation::from_parts(
            domain.0,
            member,
            row.index(),
            archetype.table,
            archetype.variant,
        );
        let mut targets = Vec::with_capacity(slots.len());
        let mut independent_targets = independent.iter();
        for &(id, source, _) in &slots {
            let target = match source {
                ComponentStorage::TableColumn(column) => rows.slot(false, column),
                ComponentStorage::LocalColumn(column) => rows.slot(true, column),
                ComponentStorage::Independent => {
                    independent_targets.next().map(|slot| slot.value())
                }
            }
            .expect("已准备的安装槽缺失");
            install.slots.push((id, target));
            targets.push(target);
        }
        values.write(&mut BundleWriter {
            world,
            context: BundleContext {
                entities,
                pending,
                access,
            },
            components,
            types: &types,
            layouts: &layouts,
            targets: &targets,
            written: &mut install.written,
        });
        // A safe Bundle can catch the writer's rejection, but cannot clear it.
        assert!(
            access.mode.get() == expected_mode && install.written == components.len(),
            "Bundle 未按声明完整写入"
        );
        // After the first publication, a failure is an internal invariant
        // violation. Neither the guard nor shutdown may see a half commit.
        let commit = IncompleteRemoval { access };
        let mut independent = independent.into_iter();
        for &(_, source, demand) in &slots {
            let ticks = pi_ecs_types::change_detection::ComponentTicks {
                added: demand.added_tick.then_some(tick),
                changed: demand.changed_tick.then_some(tick),
            };
            match source {
                ComponentStorage::TableColumn(column) => rows.set_ticks(false, column, ticks),
                ComponentStorage::LocalColumn(column) => rows.set_ticks(true, column, ticks),
                ComponentStorage::Independent => {
                    independent.next().expect("独立槽缺失").publish(ticks)
                }
            }
        }
        rows.publish(entity);
        entities.publish_insert(entity, location);
        install.provisional_entity = None;
        install.written = 0;
        std::mem::forget(commit);
        if host {
            std::ptr::addr_of_mut!((*raw).change_tick).write(tick);
        }
        let owned = OwnedEntity {
            entity,
            entities,
            pending_destruction: pending,
            access,
        };
        // Storage owns the row now. Unwind stops this world before the owned
        // handle releases its strong; normal shutdown can still clean the row.
        let mut publish = RemovalGuard {
            access,
            armed: true,
        };
        let notifications = &*std::ptr::addr_of!((*raw).notifications);
        for &(id, _, _) in &slots {
            use crate::notification::NoticeKind;
            notifications.append_change(id, NoticeKind::Added, entity, tick);
            notifications.append_change(id, NoticeKind::Changed, entity, tick);
        }
        publish.armed = false;
        Ok(owned)
    }
}

impl World {
    pub(super) unsafe fn change_archetype_in_cell_inner<B: crate::bundle::Bundle>(
        cell: crate::unsafe_world_cell::UnsafeWorldCell<'_>,
        entity: Entity,
        values: B,
        removed: &[ComponentId],
    ) -> Result<(), EcsError> {
        use crate::bundle::BundleContext;
        use pi_ecs_types::error::{ErrorKind, classified_error};
        let root = cell.pointer.as_ptr();
        // SAFETY: 调用方持结构权限；只投影同源字段，Bundle 回调不持有实体槽引用。
        let (entities, registry, pending, access) = unsafe {
            (
                &(*root).entities,
                &(*root).registry,
                &(*root).pending_destruction,
                &(*root).access,
            )
        };
        let location = {
            let identities = entities;
            let location = identities
                .locate(entity)
                .ok_or_else(|| classified_error(ErrorKind::NotFound, "实体位置不存在"))?;
            if identities
                .counts(entity)
                .is_none_or(|(strong, _)| strong == 0)
            {
                return Err(classified_error(
                    ErrorKind::InvalidState,
                    "实体不可结构修改",
                ));
            }
            location
        };
        let source = unsafe { &(*root).storage }
            .as_ref()
            .expect("冻结存储缺失")
            .archetype(location.archetype())
            .expect("活原型缺失");
        let contains = |id: ComponentId| source.layout().contains(id);
        let added = B::component_types()
            .into_iter()
            .map(|ty| {
                registry
                    .component_ids
                    .get(&ty)
                    .copied()
                    .ok_or_else(|| classified_error(ErrorKind::NotFound, "新增组件未登记"))
            })
            .collect::<Result<Vec<_>, _>>()?;
        let mut sorted_added = added.clone();
        sorted_added.sort_unstable();
        let mut removed = removed.to_vec();
        removed.sort_unstable();
        if sorted_added.windows(2).any(|pair| pair[0] == pair[1])
            || removed.windows(2).any(|pair| pair[0] == pair[1])
            || added.iter().copied().any(contains)
            || removed.iter().copied().any(|id| !contains(id))
        {
            return Err(classified_error(
                ErrorKind::InvalidInput,
                "严格增删与当前原型不符",
            ));
        }
        values.validate(&BundleContext {
            entities,
            pending,
            access,
        })?;
        if added.is_empty() && removed.is_empty() {
            return Ok(());
        }
        unsafe { Self::maintain_change_ticks(root) };
        let tick = unsafe { (*root).change_tick }.next();
        // SAFETY: 同源值、有序清单和严格增删已验证；直到返回均独占业务视图。
        unsafe { Self::change_components_rc(cell, entity, &added, values, &removed, tick, true) }
    }
}

impl World {
    pub(crate) unsafe fn remove_components_rc(
        cell: crate::unsafe_world_cell::UnsafeWorldCell<'_>,
        entity: Entity,
        removed: &[ComponentId],
        tick: crate::change_detection::ChangeTick,
        host: bool,
    ) -> Result<(), EcsError> {
        unsafe { Self::change_components_rc(cell, entity, &[], (), removed, tick, host) }
    }

    // The caller must have checked the same-source Bundle and its ordered component IDs.
    pub(crate) unsafe fn change_components_rc<B: crate::bundle::Bundle>(
        cell: crate::unsafe_world_cell::UnsafeWorldCell<'_>,
        entity: Entity,
        added: &[ComponentId],
        values: B,
        removed: &[ComponentId],
        tick: crate::change_detection::ChangeTick,
        host: bool,
    ) -> Result<(), EcsError> {
        unsafe {
            crate::structural_change::execute_alter(
                cell, entity, added, values, removed, tick, host, None,
            )
        }
    }
}

impl World {
    pub(crate) fn read_change_tick_inner(_world: &World) -> crate::change_detection::ChangeTick {
        _world.change_tick
    }
}
impl World {
    pub(crate) fn pin_inner(_world: WorldRef<'_>) -> Result<crate::world::WorldPin<'_>, EcsError> {
        {
            host_idle(_world)?;
            _world.access.mode.set(crate::world::AccessMode::Pinning(1));
            Ok(crate::world::WorldPin { world: _world })
        }
    }
}
impl<'w> crate::world::WorldPin<'w> {
    pub(crate) fn pin_get_inner<'a, C: crate::component::Component>(
        _pin: &'a crate::world::WorldPin<'w>,
        _entity: Entity,
    ) -> Option<crate::component::ComponentRead<'a, 'w, C>> {
        {
            let world = crate::unsafe_world_cell::UnsafeWorldCell::from_ref(_pin.world);
            let location = _pin.world.locate(_entity)?;
            // SAFETY: the original pin covers shared access for the returned short borrow.
            unsafe { World::read_component_at::<C>(world, _entity, location) }
        }
    }
}
impl<'w> crate::world::WorldPin<'w> {
    pub(crate) fn drop_pin_inner(_pin: &mut crate::world::WorldPin<'w>) {
        {
            let mode = _pin.world.access.mode.get();
            match mode {
                crate::world::AccessMode::Pinning(1) => {
                    _pin.world.access.mode.set(crate::world::AccessMode::Idle)
                }
                crate::world::AccessMode::Pinning(n) if n > 1 => _pin
                    .world
                    .access
                    .mode
                    .set(crate::world::AccessMode::Pinning(n - 1)),
                crate::world::AccessMode::Stopped => {}
                _ => std::process::abort(),
            }
        }
    }
}
impl World {
    pub(crate) fn read_scope_inner<'w, R>(
        _world: WorldRef<'w>,
        _run: impl for<'a> FnOnce(&'a crate::world::WorldPin<'w>) -> R,
    ) -> Result<R, EcsError> {
        let pin = Self::pin_inner(_world)?;
        Ok(_run(&pin))
    }
}
impl World {
    pub(crate) fn write_inner(
        _world: WorldRef<'_>,
    ) -> Result<crate::world::WorldWrite<'_>, EcsError> {
        {
            host_idle(_world)?;
            unsafe { Self::maintain_change_ticks(_world) };
            let next = _world.change_tick.next();
            _world.change_tick = next;
            _world
                .access
                .mode
                .set(crate::world::AccessMode::Maintaining);
            let tick = next;
            Ok(crate::world::WorldWrite {
                world: _world,
                tick,
            })
        }
    }
}
impl<'w> crate::world::WorldWrite<'w> {
    pub(crate) fn drop_write_inner(_access: &mut crate::world::WorldWrite<'w>) {
        {
            let mode = _access.world.access.mode.get();
            match mode {
                crate::world::AccessMode::Maintaining if !std::thread::panicking() => _access
                    .world
                    .access
                    .mode
                    .set(crate::world::AccessMode::Idle),
                crate::world::AccessMode::Maintaining => _access.world.access.stop(),
                crate::world::AccessMode::Stopped => {}
                _ => std::process::abort(),
            }
        }
    }
}
impl World {
    pub(crate) fn write_scope_inner<'w, R>(
        _world: WorldRef<'w>,
        _run: impl for<'a> FnOnce(&'a mut crate::world::WorldWrite<'w>) -> R,
    ) -> Result<R, EcsError> {
        let mut write = Self::write_inner(_world)?;
        Ok(_run(&mut write))
    }
}
impl World {
    pub(crate) fn query_state_inner<Q: crate::query::QueryData>(
        _world: &mut World,
    ) -> Result<crate::query::QueryState<Q>, EcsError> {
        Self::query_state_filtered_inner::<Q, crate::query::NoFilter>(_world)
    }
}
impl World {
    pub(crate) fn query_state_filtered_inner<
        Q: crate::query::QueryData,
        F: crate::query::QueryFilter,
    >(
        _world: &mut World,
    ) -> Result<crate::query::QueryState<Q, F>, EcsError> {
        return crate::query::QueryState::new(_world);
    }
}

impl World {
    pub(super) unsafe fn advance_scope_tick_inner(
        cell: crate::unsafe_world_cell::UnsafeWorldCell<'_>,
    ) -> crate::change_detection::ChangeTick {
        let root = cell.pointer.as_ptr();
        unsafe {
            Self::maintain_change_ticks(root);
            let tick = (*root).change_tick.next();
            (*root).change_tick = tick;
            tick
        }
    }

    pub(super) unsafe fn scope_write_component_at_inner<
        'a,
        'w: 'a,
        C: crate::component::Component,
    >(
        cell: crate::unsafe_world_cell::UnsafeWorldCell<'w>,
        entity: Entity,
        location: EntityLocation,
    ) -> Option<crate::component::ComponentWrite<'a, 'w, C>> {
        // SAFETY: Scope holds the unique operation borrow; the clock is disjoint from all value views.
        unsafe {
            Self::maintain_change_ticks(cell.pointer.as_ptr());
            Self::write_component_with_tick::<C>(cell, entity, location, || {
                let root = cell.pointer.as_ptr();
                let clock = &mut (*root).change_tick;
                *clock = clock.next();
                *clock
            })
        }
    }

    pub(super) unsafe fn read_component_at_inner<'a, 'w: 'a, C: crate::component::Component>(
        cell: crate::unsafe_world_cell::UnsafeWorldCell<'w>,
        entity: Entity,
        location: EntityLocation,
    ) -> Option<crate::component::ComponentRead<'a, 'w, C>> {
        unsafe {
            let (storage, info, source) = Self::component_source_at::<C>(cell, location)?;
            let pointer = match source {
                crate::archetype::ComponentStorage::TableColumn(column) => storage
                    .table(location.archetype().table)
                    .expect("活行 Table 缺失")
                    .column_address(column)
                    .expect("活行列缺失")
                    .as_ref()
                    .bind_view()
                    .read(location.table_row() as usize),
                crate::archetype::ComponentStorage::LocalColumn(column) => storage
                    .archetype_column_address(location.archetype(), column)?
                    .as_ref()
                    .bind_view()
                    .read(location.archetype_row().index() as usize),
                crate::archetype::ComponentStorage::Independent => storage
                    .independent(info.id)
                    .expect("独立存储缺失")
                    .bind_view()
                    .read(entity)
                    .expect("活独立存储值缺失"),
            };
            Some(crate::component::read_component::<C>(
                &*pointer.as_non_null().cast::<C>().as_ptr(),
                cell,
            ))
        }
    }

    pub(crate) unsafe fn write_component_at<'a, 'w: 'a, C: crate::component::Component>(
        cell: crate::unsafe_world_cell::UnsafeWorldCell<'w>,
        entity: Entity,
        location: EntityLocation,
        tick: crate::change_detection::ChangeTick,
    ) -> Option<crate::component::ComponentWrite<'a, 'w, C>> {
        unsafe { Self::write_component_with_tick::<C>(cell, entity, location, || tick) }
    }

    unsafe fn write_component_with_tick<'a, 'w: 'a, C: crate::component::Component>(
        cell: crate::unsafe_world_cell::UnsafeWorldCell<'w>,
        entity: Entity,
        location: EntityLocation,
        tick: impl FnOnce() -> crate::change_detection::ChangeTick,
    ) -> Option<crate::component::ComponentWrite<'a, 'w, C>> {
        use crate::change_detection::{ChangeMarker, ChangeTarget, NoticeWrite};
        unsafe {
            let (storage, info, source) = Self::component_source_at::<C>(cell, location)?;
            let tick = tick();
            // Read obtains only the raw address, without creating a shared value reference.
            // The original exclusive authorization independently permits the write.
            let (address, ticks) = match source {
                crate::archetype::ComponentStorage::TableColumn(column) => {
                    let view = storage
                        .table(location.archetype().table)
                        .expect("活行 Table 缺失")
                        .column_address(column)
                        .expect("活行列缺失")
                        .as_ref()
                        .bind_view();
                    let row = location.table_row() as usize;
                    let address = view.read(row).as_non_null();
                    let (_, ticks) = view.write(row);
                    (address, ticks)
                }
                crate::archetype::ComponentStorage::LocalColumn(column) => {
                    let view = storage
                        .archetype_column_address(location.archetype(), column)?
                        .as_ref()
                        .bind_view();
                    let row = location.archetype_row().index() as usize;
                    let address = view.read(row).as_non_null();
                    let (_, ticks) = view.write(row);
                    (address, ticks)
                }
                crate::archetype::ComponentStorage::Independent => {
                    let view = storage
                        .independent(info.id)
                        .expect("独立存储缺失")
                        .bind_view();
                    let address = view.read(entity).expect("活独立存储值缺失").as_non_null();
                    let (_, ticks) = view.write(entity).expect("活独立存储值缺失");
                    (address, ticks)
                }
            };
            let marker = ChangeMarker {
                tick,
                target: ChangeTarget::Component {
                    ticks,
                    demand: &info.tracking,
                    notice: info.tracking.changed_notice.then(|| NoticeWrite {
                        notifications: &*std::ptr::addr_of!((*cell.pointer.as_ptr()).notifications),
                        access: &*std::ptr::addr_of!((*cell.pointer.as_ptr()).access),
                        component: info.id,
                        entity,
                        borrow: std::marker::PhantomData,
                    }),
                },
            };
            Some(crate::component::write_component::<C>(
                &mut *address.cast::<C>().as_ptr(),
                cell,
                marker,
            ))
        }
    }

    unsafe fn component_source_at<'w, C: crate::component::Component>(
        cell: crate::unsafe_world_cell::UnsafeWorldCell<'w>,
        location: EntityLocation,
    ) -> Option<(
        &'w pi_ecs_storage::storage::WorldStorage,
        &'w ComponentInfo,
        crate::archetype::ComponentStorage,
    )> {
        unsafe {
            let world = cell.pointer.as_ptr();
            let registry = &*std::ptr::addr_of!((*world).registry);
            let id = registry.component_ids.get(&std::any::TypeId::of::<C>())?;
            let storage = (&*std::ptr::addr_of!((*world).storage))
                .as_ref()
                .expect("活实体存储缺失");
            let archetype = storage
                .archetype(location.archetype())
                .expect("活实体原型缺失");
            let info = registry.component(*id).expect("组件登记缺失");
            let layout = archetype.layout();
            let source = match info.storage {
                StoragePolicy::IndependentOnly => layout
                    .independent_components()
                    .binary_search(id)
                    .ok()
                    .map(|_| crate::archetype::ComponentStorage::Independent),
                StoragePolicy::TableEligible => layout.column_storage_of(*id),
            }?;
            Some((storage, info, source))
        }
    }
}

impl crate::world::WorldWrite<'_> {
    pub(crate) fn require_active(&self) {
        // Option-returning APIs reserve None for a missing value.
        assert!(
            self.world.access.mode.get() == crate::world::AccessMode::Maintaining,
            "组件或资源访问要求有效的宿主写授权"
        );
    }
}

fn host_idle(world: &World) -> Result<(), EcsError> {
    // Cell 不实现 Copy 的模式以 replace/read/restore 短读，绝不解除授权。
    let mode = world.access.mode.get();
    let idle = matches!(mode, crate::world::AccessMode::Idle);
    if !idle || !matches!(world.shutdown, crate::shutdown::ShutdownState::Open) {
        return Err(pi_ecs_types::error::classified_error(
            pi_ecs_types::error::ErrorKind::InvalidState,
            "宿主入口要求未关闭且 Idle",
        ));
    }
    Ok(())
}
use crate::{
    archetype::Archetype,
    component::{ComponentId, ComponentInfo, StoragePolicy},
    world::{World, WorldRef},
};
use pi_ecs_storage::table::{TableLayout, TableRow};
use pi_ecs_types::{
    entity::ArchetypeId,
    entity::{Entity, EntityLocation},
    error::EcsError,
};
impl World {
    pub(super) fn validate_building_inner(&self) -> Result<(), EcsError> {
        host_idle(self)?;
        if self.commands.has_receiver_claims() {
            return Err(pi_ecs_types::error::classified_error(
                pi_ecs_types::error::ErrorKind::InvalidState,
                "World 仍有外部命令消费资格",
            ));
        }
        if self.registry.frozen
            || self.storage.is_some()
            || self.notifications.subscriptions.iter().next().is_some()
            || self.tracking.queries.iter().next().is_some()
        {
            return Err(pi_ecs_types::error::classified_error(
                pi_ecs_types::error::ErrorKind::InvalidState,
                "只接受未冻结且无外部登记责任的 World",
            ));
        }
        Ok(())
    }
    pub(crate) fn register_component_inner<T: crate::component::Component>(
        world: &mut World,
        storage: StoragePolicy,
    ) -> Result<ComponentId, EcsError> {
        host_idle(world)?;
        let id = world.registry.register_component::<T>(storage)?;
        let info = world.registry.component(id).expect("已登记组件");
        if info.uses_node_pool {
            world.entity_nodes.register::<T>();
        }
        let index = id.0 as usize;
        if world.notifications.components.len() <= index {
            world.notifications.components.resize_with(index + 1, || {
                crate::notification::ComponentNoticeStreams {
                    added: None,
                    changed: None,
                    removed: None,
                }
            });
        }
        if world.notifications.layouts.len() <= index {
            world.notifications.layouts.resize(index + 1, None);
        }
        if world.notifications.type_ids.len() <= index {
            world.notifications.type_ids.resize(index + 1, None);
        }
        world.notifications.layouts[index] = Some(info.layout);
        world.notifications.type_ids[index] = Some(info.type_id);
        Ok(id)
    }
}
impl World {
    pub(crate) fn register_table_inner(
        world: &mut World,
        components: &[ComponentId],
    ) -> Result<ArchetypeId, EcsError> {
        host_idle(world)?;
        world.registry.register_table(components)
    }
}
impl World {
    pub(crate) fn finish_registration_inner(world: &mut World) -> Result<(), EcsError> {
        host_idle(world)?;
        if world.storage.is_some() {
            return Ok(());
        }
        let next_epoch = world.layout_epoch.checked_add(1).ok_or_else(|| {
            pi_ecs_types::error::classified_error(
                pi_ecs_types::error::ErrorKind::ResourceExhausted,
                "布局代次耗尽",
            )
        })?;
        // 先构建全部物理存储；失败时 registry 未冻结，局部存储直接丢弃。
        let storage = build_world_storage_inner(&world.registry, world.partition_count)?;
        // 再提交元数据冻结；其失败保持 registry 未冻结，不安装 storage。
        world.registry.freeze(world.partition_count)?;
        world.storage = Some(storage);
        world.layout_epoch = next_epoch;
        Ok(())
    }
}
/// 按当前 registry 构建全局物理存储；不提交冻结、不安装到 World。
/// 顺序固定：Table 升序 → 组件升序，构建 Table/列/全局独立存储/基础原型成员；不按分区复制。
pub(crate) fn build_world_storage_inner(
    registry: &crate::registry::TypeRegistry,
    domains: usize,
) -> Result<pi_ecs_storage::storage::WorldStorage, EcsError> {
    let component_count = registry.components.len();
    let mut independent: Vec<Option<pi_ecs_storage::independent_storage::IndependentStorage>> =
        (0..component_count).map(|_| None).collect();
    for info in &registry.components {
        if info.storage != crate::component::StoragePolicy::IndependentOnly {
            continue;
        }
        let slot = info.id.0 as usize;
        if slot >= independent.len() {
            return Err(pi_ecs_types::error::classified_error(
                pi_ecs_types::error::ErrorKind::Internal,
                "组件编号与注册表长度不一致",
            ));
        }
        independent[slot] = Some(
            pi_ecs_storage::independent_storage::IndependentStorage::with_domains(
                info.id,
                info.layout,
                domains,
            )?,
        );
    }

    let mut tables = Vec::with_capacity(registry.tables.len());
    for layout in &registry.tables {
        let mut columns = Vec::with_capacity(layout.columns().len());
        for &component in layout.columns() {
            let info = registry
                .components
                .get(component.0 as usize)
                .ok_or_else(|| {
                    pi_ecs_types::error::classified_error(
                        pi_ecs_types::error::ErrorKind::Internal,
                        "Table 列引用了未登记组件",
                    )
                })?;
            columns.push(pi_ecs_storage::column::Column::new(component, info.layout)?);
        }
        tables.push(pi_ecs_storage::table::Table::new(
            layout,
            columns.into_boxed_slice(),
        )?);
    }

    pi_ecs_storage::storage::WorldStorage::new(
        tables.into_boxed_slice(),
        independent.into_boxed_slice(),
    )
}
impl World {
    pub(crate) fn register_archetype_inner(
        world: &mut World,
        components: &[ComponentId],
    ) -> Result<ArchetypeId, EcsError> {
        host_idle(world)?;
        let plan = world.registry.plan_archetype(
            world.storage.as_ref().ok_or_else(|| {
                pi_ecs_types::error::classified_error(
                    pi_ecs_types::error::ErrorKind::InvalidState,
                    "World 尚未冻结",
                )
            })?,
            components,
        )?;
        install_archetype(world, plan)
    }
}
fn install_archetype(
    world: &World,
    plan: crate::registry::ArchetypePlan,
) -> Result<ArchetypeId, EcsError> {
    let storage = world.storage.as_ref().ok_or_else(|| {
        pi_ecs_types::error::classified_error(
            pi_ecs_types::error::ErrorKind::Internal,
            "冻结 World 缺少物理存储",
        )
    })?;
    world.registry.publish_archetype(storage, plan)
}

impl World {
    pub(crate) fn component_info_inner(world: &World, id: ComponentId) -> Option<&ComponentInfo> {
        world.registry.component(id)
    }
}
pub(crate) fn component_id_inner<C: crate::component::Component>(
    world: &World,
) -> Option<ComponentId> {
    world
        .registry
        .component_ids
        .get(&std::any::TypeId::of::<C>())
        .copied()
}
impl World {
    pub(crate) fn table_layout_inner(world: &World, id: ArchetypeId) -> Option<&TableLayout> {
        if id.variant.0 != 0 {
            return None;
        }
        world
            .storage
            .as_ref()
            .and_then(|storage| storage.table(id.table))
            .map(|table| table.layout())
            .or_else(|| world.registry.table(id.table))
    }
}
impl World {
    pub(crate) fn archetype_inner(world: &World, id: ArchetypeId) -> Option<&Archetype> {
        world.storage.as_ref()?.archetype(id)
    }
    pub(super) fn table_layouts_inner(&self) -> Result<&[TableLayout], EcsError> {
        if !self.registry.frozen {
            return Err(pi_ecs_types::error::classified_error(
                pi_ecs_types::error::ErrorKind::InvalidState,
                "登记尚未冻结",
            ));
        }
        Ok(&self.registry.tables)
    }
    pub(super) fn archetypes_inner(&self) -> Result<crate::archetype::ArchetypeIter<'_>, EcsError> {
        if !self.registry.frozen {
            return Err(pi_ecs_types::error::classified_error(
                pi_ecs_types::error::ErrorKind::InvalidState,
                "登记尚未冻结",
            ));
        }
        Ok(crate::archetype::ArchetypeIter::new(
            self.storage.as_ref().expect("冻结存储缺失"),
        ))
    }
}
// 旧 fetch_add 分配会在溢出后重新分配历史身份，已停用；新分配协议见 World::allocate_identity。

impl World {
    pub(crate) fn with_partitions_inner<const PARTITION_COUNT: usize>() -> Result<World, EcsError> {
        if !(1..=pi_ecs_types::entity::MAX_PARTITIONS).contains(&PARTITION_COUNT) {
            return Err(pi_ecs_types::error::classified_error(
                pi_ecs_types::error::ErrorKind::InvalidInput,
                "分区数量超出允许范围",
            ));
        }
        let binding = Self::allocate_identity()?;
        let entities = crate::entity_store::EntityStore::new(PARTITION_COUNT)?;
        let commands = pi_ecs_command::command::CommandHub::new()?;

        let resources = crate::resource::ResourceStore {
            entries: Vec::new(),
            ids: Default::default(),
        };

        let multi_resources = crate::resource::MultiResourceStore {
            age_ticks: Vec::new(),
            entries: Default::default(),
            ids: Default::default(),
        };

        let entity_nodes = Default::default();

        let access = crate::world::AccessState::new();
        let change_tick = crate::change_detection::ChangeTick::INITIAL;

        Ok(World {
            tracking: crate::tracking::TrackingRegistry {
                queries: pi_slotmap::SlotMap::with_key(),
            },
            shutdown: crate::shutdown::ShutdownState::Open,
            binding,
            entities: entities,
            commands,

            resources,
            query_defaults: crate::query_data::QueryDefaults {
                values: Default::default(),
            },
            multi_resources,
            pending_destruction: crate::destruction::PendingDestruction {
                pending: Default::default(),
                reclamation: Default::default(),
            },
            entity_nodes,
            partition_count: PARTITION_COUNT,
            change_tick,
            last_tick_maintenance: change_tick,
            tick_maintenance_epoch: 0,
            notifications: crate::notification::Notifications {
                subscriptions: Default::default(),
                components: Vec::new(),
                layouts: Vec::new(),
                type_ids: Vec::new(),
            },
            layout_epoch: 0,
            registry: crate::registry::TypeRegistry::new(),
            storage: None,
            access,
        })
    }
}
impl World {
    pub(crate) fn register_archetype_on_inner(
        world: &mut World,
        base: ArchetypeId,
        components: &[ComponentId],
    ) -> Result<ArchetypeId, EcsError> {
        host_idle(world)?;
        let plan = world.registry.plan_archetype_on(
            world.storage.as_ref().ok_or_else(|| {
                pi_ecs_types::error::classified_error(
                    pi_ecs_types::error::ErrorKind::InvalidState,
                    "World 尚未冻结",
                )
            })?,
            base,
            components,
        )?;
        install_archetype(world, plan)
    }
}
impl World {
    pub(crate) fn locate_inner(world: &World, entity: Entity) -> Option<EntityLocation> {
        world.entities.locate(entity)
    }
}

impl World {
    pub(crate) fn reclaim_notifications_inner(world: &mut World) -> Result<(), EcsError> {
        Self::with_maintenance(world, false, Self::reclaim_notifications_authorized)
    }
    pub(crate) fn reclaim_notifications_authorized(
        cell: crate::unsafe_world_cell::UnsafeWorldCell<'_>,
    ) -> Result<(), EcsError> {
        let root = cell.pointer.as_ptr();
        // SAFETY: 仅独占维护主体调用，所有通知批次已退出；移出后始终保活原队列分配。
        let pointers = unsafe {
            let notices = &mut (*root).notifications;
            notices.reclaim();
            notices.reclaim_removed_raw()
        };
        let context = crate::destruction::ReleaseContext {
            world: cell,
            mode: crate::destruction::ReleaseMode::Normal,
        };
        struct Remaining<'w> {
            context: crate::destruction::ReleaseContext<'w>,
            values: std::vec::IntoIter<(ComponentId, *mut u8)>,
        }
        impl Remaining<'_> {
            unsafe fn release(&self, component: ComponentId, pointer: *mut u8) {
                let root = self.context.world.pointer.as_ptr();
                unsafe {
                    crate::destruction::release_value(
                        &self.context,
                        (&(*root).registry)
                            .component(component)
                            .expect("Removed 组件元数据缺失"),
                        pi_ecs_storage::ptr::OwningPtr::from_raw(
                            std::ptr::NonNull::new(pointer).expect("Removed 值地址为空"),
                        ),
                    );
                }
            }
        }
        impl Drop for Remaining<'_> {
            fn drop(&mut self) {
                // 已移出的整批责任必须清偿；首个回调 panic 后其余值不重投来源队列。
                // 展开中第二个业务析构失败不能再次展开，沿不可恢复清理故障终止。
                if std::thread::panicking() {
                    unsafe { &(*self.context.world.pointer.as_ptr()).access }
                        .mode
                        .set(crate::world::AccessMode::Stopped);
                }
                while let Some((component, pointer)) = self.values.next() {
                    if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe {
                        self.release(component, pointer)
                    }))
                    .is_err()
                    {
                        std::process::abort();
                    }
                }
            }
        }
        let mut remaining = Remaining {
            context,
            values: pointers.into_iter(),
        };
        while let Some((component, pointer)) = remaining.values.next() {
            // 从责任迭代器取走后才调用，panic 不会重复释放当前值；源队列一直保活。
            unsafe { remaining.release(component, pointer) };
        }
        Ok(())
    }
}
impl World {
    pub(crate) fn compact_storage_inner(world: &mut World) -> Result<(), EcsError> {
        {
            let (mut guard, storage, entities) = begin_host_maintenance(world)?;
            let result = storage.compact().map(|positions| {
                for repair in positions {
                    let previous = entities
                        .locate(repair.entity)
                        .filter(|location| location.archetype() == repair.archetype)
                        .expect("整理返回失效实体或错误原型");
                    let repaired = EntityLocation::from_parts(
                        previous.partition().0,
                        repair.archetype_row,
                        repair.table_row.index(),
                        repair.archetype.table,
                        repair.archetype.variant,
                    );
                    entities.repair_location(repair.entity, repaired);
                }
            });
            guard.complete();
            result
        }
    }
}

fn begin_host_maintenance(
    world: &mut World,
) -> Result<
    (
        crate::world::MaintenanceGuard<'_>,
        &mut pi_ecs_storage::storage::WorldStorage,
        &mut crate::entity_store::EntityStore,
    ),
    EcsError,
> {
    use crate::world::AccessMode;
    host_idle(world)?;
    let storage = world
        .storage
        .as_mut()
        .filter(|_| world.registry.frozen)
        .ok_or_else(|| {
            pi_ecs_types::error::classified_error(
                pi_ecs_types::error::ErrorKind::InvalidState,
                "维护要求冻结存储",
            )
        })?;
    world.access.mode.set(AccessMode::Maintaining);
    let guard = crate::world::MaintenanceGuard {
        running: false,
        access: &world.access,
        completed: false,
    };
    Ok((guard, storage, &mut world.entities))
}

pub fn reborrow_world<'a, 'b>(world: &'a mut WorldRef<'b>) -> WorldRef<'a> {
    &mut **world
}

#[cfg(test)]
mod build_tests {
    use super::*;
    use crate::component::{Component, PlainAccess, StoragePolicy};

    struct Position(u32);

    impl Component for Position {
        type Access = PlainAccess;
    }

    struct Velocity(u32);

    impl Component for Velocity {
        type Access = PlainAccess;
    }

    struct Other(u32);

    impl Component for Other {
        type Access = PlainAccess;
    }

    struct IndependentTag(u32);

    impl Component for IndependentTag {
        type Access = PlainAccess;
    }

    struct Dropped(std::sync::Arc<std::sync::atomic::AtomicUsize>);

    impl Component for Dropped {
        type Access = PlainAccess;
    }

    impl Drop for Dropped {
        fn drop(&mut self) {
            self.0.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
    }

    #[test]
    fn world_constructs_with_fixed_partition_count() {
        let world = World::new().unwrap();
        assert_eq!(world.partition_count, 1);
        assert!(world.storage.is_none());

        let world = World::with_partitions::<2>().unwrap();
        assert_eq!(world.partition_count, 2);

        assert!(World::with_partitions::<0>().is_err());
        assert!(World::with_partitions::<4097>().is_err());
    }

    #[test]
    fn empty_world_freezes_and_installs_storage() {
        let mut world = World::new().unwrap();
        world.finish_registration().unwrap();
        assert!(world.storage.is_some());
        assert!(world.registry.frozen);
        assert_eq!(world.layout_epoch, 1);
    }

    #[test]
    fn rc_host_component_read_and_write_use_the_published_slot() {
        let mut world = World::new().unwrap();
        let position = world
            .register_component::<Position>(StoragePolicy::TableEligible)
            .unwrap();
        let archetype = world.register_table(&[position]).unwrap();
        world.finish_registration().unwrap();
        let storage = world.storage.as_mut().unwrap();
        let mut table = storage.table_mut(archetype.table).unwrap();
        let row = table.claim_row().unwrap();
        let mut value = std::mem::ManuallyDrop::new(Position(17));
        // SAFETY: this physical seam consumes the single prepared value exactly once.
        unsafe {
            table
                .column_mut(pi_ecs_storage::table::ColumnId(0))
                .unwrap()
                .insert_raw(
                    row.index() as usize,
                    std::ptr::addr_of_mut!(*value).cast(),
                    std::alloc::Layout::new::<Position>(),
                );
        }
        let entity = world
            .entities
            .allocate(
                pi_ecs_types::entity::AllocationDomain(0),
                EntityLocation::from_parts(
                    0,
                    0,
                    row.index(),
                    archetype.table,
                    pi_ecs_types::entity::VariantId(0),
                ),
            )
            .unwrap();
        table.publish_row(row, entity).unwrap();
        storage.append_member(archetype, entity, row).unwrap();

        assert_eq!(world.pin().unwrap().get::<Position>(entity).unwrap().0, 17);
        world
            .entity_scope(|scope| {
                assert!(scope.get::<Velocity>(entity)?.is_none());
                assert_eq!(scope.get::<Position>(entity)?.unwrap().0, 17);
                scope.get_mut::<Position>(entity)?.unwrap().0 = 63;
                Ok(())
            })
            .unwrap();
        assert_eq!(world.pin().unwrap().get::<Position>(entity).unwrap().0, 63);
        world
            .entity_scope(|scope| {
                scope.access.stop();
                assert!(scope.get::<Position>(entity).is_err());
                assert!(scope.get_mut::<Position>(entity).is_err());
                Ok(())
            })
            .unwrap();
        assert!(world.write().is_err());
        world.close().unwrap();
    }

    #[test]
    fn rc_schedule_scope_preserves_the_original_error_after_stop() {
        let mut world = World::new().unwrap();
        world.finish_registration().unwrap();
        let error = world
            .schedule_scope::<()>(|world| {
                world.stop_in_run()?;
                Err(pi_ecs_types::error::classified_error(
                    pi_ecs_types::error::ErrorKind::ResourceExhausted,
                    "original stage diagnostic",
                ))
            })
            .unwrap_err();
        assert!(format!("{error:?}").contains("original stage diagnostic"));
        assert!(world.is_stopped());
        world.close().unwrap();
    }

    #[test]
    fn rc_host_scopes_release_authority_and_stop_on_unwind() {
        let mut world = World::new().unwrap();
        assert!(world.entity_scope(|_| Ok(())).is_err());
        world.finish_registration().unwrap();
        let missing = Entity::default();
        assert!(
            world
                .entity_scope(|scope| Ok(scope.try_acquire(missing)?.entity()))
                .is_err()
        );
        let before = world.read_change_tick();
        world
            .entity_scope(|scope| {
                assert!(scope.try_acquire(missing).is_err());
                Ok(())
            })
            .unwrap();
        world.write_scope(|_| ()).unwrap();
        assert_eq!(world.read_change_tick().get(), before.get() + 1);
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            world.entity_scope::<()>(|_| panic!("entity scope panic"))
        }));
        assert!(result.is_err());
        assert!(world.is_stopped());
        assert!(world.entity_scope(|_| Ok(())).is_err());
        assert!(
            world
                .entity_scope(|scope| Ok(scope.try_acquire(missing)?.entity()))
                .is_err()
        );
        assert!(world.write_scope(|_| ()).is_err());
        world.close().unwrap();
    }

    #[test]
    fn rc_host_move_and_settle_preserve_identity_without_changing_tick() {
        let mut world = World::with_partitions::<2>().unwrap();
        world.finish_registration().unwrap();
        let archetype = ArchetypeId {
            table: pi_ecs_types::entity::TableId(0),
            variant: pi_ecs_types::entity::VariantId(0),
        };
        // Populate the empty Table using its existing physical publication seam.
        let mut publish = || {
            let storage = world.storage.as_mut().unwrap();
            let row = storage
                .table_mut(pi_ecs_types::entity::TableId(0))
                .unwrap()
                .claim_row()
                .unwrap();
            let member = storage.member_len(archetype).unwrap();
            let location = EntityLocation::from_parts(
                0,
                member,
                row.index(),
                pi_ecs_types::entity::TableId(0),
                pi_ecs_types::entity::VariantId(0),
            );
            let entity = world
                .entities
                .allocate(pi_ecs_types::entity::AllocationDomain(0), location)
                .unwrap();
            assert_eq!(
                storage.append_member(archetype, entity, row).unwrap(),
                member
            );
            storage
                .table_mut(pi_ecs_types::entity::TableId(0))
                .unwrap()
                .publish_row(row, entity)
                .unwrap();
            entity
        };
        let first = publish();
        let last = publish();
        let mv = |entity, target| crate::partition::PartitionMove {
            entity,
            target: pi_ecs_types::entity::PartitionId(target),
        };
        let before = world.locate(last).unwrap();
        assert!(
            world
                .entity_scope(|scope| scope.move_partition(mv(last, 2)))
                .is_err()
        );
        assert_eq!(world.locate(last), Some(before));
        world
            .entity_scope(|scope| scope.move_partition(mv(last, 1)))
            .unwrap();
        assert_eq!(world.locate(last).unwrap().table_row(), before.table_row());
        assert!(unsafe { world.entity_scope(|scope| scope.delete(first)) }.unwrap());
        assert!(
            world
                .entity_scope(|scope| scope.move_partition(mv(first, 0)))
                .is_err()
        );
        world.flush_destruction().unwrap();
        let tick = world.read_change_tick();
        // A published row with strong=0 is still present until the next destruction round.
        assert!(unsafe { world.entity_scope(|scope| scope.delete(last)) }.unwrap());
        world.compact_storage().unwrap();
        let after = world.locate(last).unwrap();
        assert_eq!(after.partition(), pi_ecs_types::entity::PartitionId(1));
        assert_eq!((after.table_row(), after.archetype_row().index()), (0, 0));
        assert_eq!(world.read_change_tick(), tick);
        world.flush_destruction().unwrap();
        assert!(world.locate(last).is_none());
    }

    #[test]
    fn rc_host_archetype_registration_is_atomic_and_idempotent() {
        let mut world = World::new().unwrap();
        let position = world
            .register_component::<Position>(StoragePolicy::TableEligible)
            .unwrap();
        let tag = world
            .register_component::<IndependentTag>(StoragePolicy::IndependentOnly)
            .unwrap();
        let base = world.register_table(&[position]).unwrap();
        assert!(world.register_archetype(&[position, tag]).is_err());
        world.finish_registration().unwrap();
        let count = world.archetypes().unwrap().len();
        assert!(world.register_archetype_on(base, &[tag]).is_err());
        assert!(world.register_archetype(&[tag, tag]).is_err());
        world
            .schedule_scope(|world| {
                assert!(world.register_archetype(&[position, tag]).is_err());
                Ok(())
            })
            .unwrap();
        assert_eq!(world.archetypes().unwrap().len(), count);
        let id = world.register_archetype_on(base, &[tag, position]).unwrap();
        assert_eq!(id.variant, pi_ecs_types::entity::VariantId(1));
        assert_eq!(world.archetype(id).unwrap().table_id(), base.table);
        assert_eq!(world.register_archetype(&[position, tag]).unwrap(), id);
        assert_eq!(world.archetypes().unwrap().len(), count + 1);
    }

    #[test]
    fn component_queries_observe_both_sides_of_a_tick_wrap() {
        use crate::bundle::ComponentValue;
        use crate::change_detection::{ChangeTick, ChangeWindow};
        use crate::query_filter::{Added, Changed};
        use pi_ecs_types::entity::AllocationDomain;

        let mut world = World::new().unwrap();
        let position = world
            .register_component::<Position>(StoragePolicy::TableEligible)
            .unwrap();
        world.register_table(&[position]).unwrap();
        world.finish_registration().unwrap();
        let mut added = world
            .query_state_filtered::<Entity, Added<Position>>()
            .unwrap();
        let mut changed = world
            .query_state_filtered::<Entity, Changed<Position>>()
            .unwrap();
        world.apply_tracking().unwrap();
        let stale = world
            .entity_scope(|scope| {
                Ok(scope
                    .insert(AllocationDomain(0), ComponentValue(Position(0)))?
                    .forget())
            })
            .unwrap();
        let stale_tick = world.read_change_tick();
        for _ in 0..7 {
            world.change_tick = world
                .change_tick
                .before(u32::MAX - ChangeTick::MAINTENANCE_INTERVAL);
            // SAFETY: test advances time with no live storage or resource views.
            unsafe { World::maintain_change_ticks(&mut world) };
        }
        let before = ChangeTick::new(std::num::NonZeroU32::new(u32::MAX - 1).unwrap());
        world.change_tick = before;
        let pre_wrap = world
            .entity_scope(|scope| {
                Ok(scope
                    .insert(AllocationDomain(0), ComponentValue(Position(1)))?
                    .forget())
            })
            .unwrap();
        assert_eq!(world.read_change_tick().get(), u32::MAX);
        let post_wrap = world
            .entity_scope(|scope| {
                Ok(scope
                    .insert(AllocationDomain(0), ComponentValue(Position(2)))?
                    .forget())
            })
            .unwrap();
        let this_run = world.read_change_tick();
        assert_eq!(this_run.get(), 1);
        let window = ChangeWindow {
            last_run: Some(before),
            this_run,
        };
        world
            .entity_scope(|scope| {
                let query = scope.bind_read_query_with_window(&mut added, window)?;
                assert_eq!(
                    query.iter().unwrap().collect::<Vec<_>>(),
                    vec![pre_wrap, post_wrap]
                );
                let query = scope.bind_read_query_with_window(&mut changed, window)?;
                assert_eq!(
                    query.iter().unwrap().collect::<Vec<_>>(),
                    vec![pre_wrap, post_wrap]
                );
                let initial = ChangeWindow {
                    last_run: None,
                    this_run,
                };
                let query = scope.bind_read_query_with_window(&mut changed, initial)?;
                assert!(query.get(stale).is_err());
                Ok(())
            })
            .unwrap();
        // Reach exactly the same low tick originally stored on the old entity.
        world.change_tick = stale_tick;
        world
            .entity_scope(|scope| {
                let query = scope.bind_read_query_with_window(
                    &mut changed,
                    ChangeWindow {
                        last_run: None,
                        this_run: stale_tick,
                    },
                )?;
                assert!(query.get(stale).is_err());
                assert!(query.get(post_wrap).is_ok());
                Ok(())
            })
            .unwrap();
        world.close().unwrap();
    }

    #[test]
    fn archetype_dedup_is_local_to_the_selected_table() {
        let mut world = World::new().unwrap();
        let position = world
            .register_component::<Position>(StoragePolicy::TableEligible)
            .unwrap();
        let tag = world
            .register_component::<IndependentTag>(StoragePolicy::IndependentOnly)
            .unwrap();
        let empty = world.register_table(&[]).unwrap();
        let positions = world.register_table(&[position]).unwrap();
        world.finish_registration().unwrap();

        let explicit = world
            .register_archetype_on(empty, &[tag, position])
            .unwrap();
        let automatic = world.register_archetype(&[position, tag]).unwrap();
        assert_eq!(explicit.table, empty.table);
        assert_eq!(automatic.table, positions.table);
        assert_eq!(explicit.variant.0, 1);
        assert_eq!(automatic.variant.0, 1);
        assert_eq!(
            world
                .register_archetype_on(empty, &[position, tag])
                .unwrap(),
            explicit
        );
        assert_eq!(
            world
                .register_archetype_on(positions, &[tag, position])
                .unwrap(),
            automatic
        );
        assert_eq!(world.archetypes().unwrap().len(), 4);
        world.close().unwrap();
    }

    #[test]
    fn rc_empty_insert_rejects_invalid_domain_and_publishes_owned_entity() {
        use pi_ecs_types::entity::AllocationDomain;
        let mut world = World::with_partitions::<2>().unwrap();
        world.finish_registration().unwrap();
        let before = world.read_change_tick();
        assert!(
            world
                .entity_scope(|scope| Ok(scope.insert(AllocationDomain(2), ())?.entity()))
                .is_err()
        );
        assert_eq!(world.read_change_tick(), before);

        let entity = world
            .entity_scope(|scope| Ok(scope.insert(AllocationDomain(1), ())?.forget()))
            .unwrap();
        assert_eq!(world.locate(entity).unwrap().partition().0, 1);
        let after_insert = world.read_change_tick();
        assert_eq!(after_insert.get(), before.get() + 1);
        let location = world.locate(entity);
        assert!(
            world
                .entity_scope(|scope| scope.change_archetype(entity, (), &[ComponentId(0)]))
                .is_err()
        );
        world
            .entity_scope(|scope| scope.change_archetype(entity, (), &[]))
            .unwrap();
        assert_eq!(world.read_change_tick(), after_insert);
        assert_eq!(world.locate(entity), location);
        assert!(unsafe { world.entity_scope(|scope| scope.delete(entity)) }.unwrap());
        world.flush_destruction().unwrap();
        assert!(world.locate(entity).is_none());
        world.close().unwrap();
    }

    #[test]
    fn rc_insert_rejects_writer_violation_even_if_bundle_catches_panic() {
        use crate::bundle::{Bundle, BundleContext, BundleWriter};
        use pi_ecs_types::entity::AllocationDomain;
        use std::{
            any::TypeId,
            panic::{AssertUnwindSafe, catch_unwind},
            sync::{
                Arc,
                atomic::{AtomicU32, Ordering},
            },
        };

        struct Undeclared(Arc<AtomicU32>);
        impl Component for Undeclared {
            type Access = PlainAccess;
        }
        impl Drop for Undeclared {
            fn drop(&mut self) {
                self.0.fetch_add(1, Ordering::Relaxed);
            }
        }
        struct CatchesRejection(Undeclared);
        impl Bundle for CatchesRejection {
            fn component_types() -> Vec<TypeId> {
                Vec::new()
            }
            fn validate(&self, _: &BundleContext<'_>) -> Result<(), EcsError> {
                Ok(())
            }
            fn write(self, writer: &mut BundleWriter<'_>) {
                let _ = catch_unwind(AssertUnwindSafe(|| writer.write(self.0)));
            }
        }

        let mut world = World::new().unwrap();
        world
            .register_component::<Undeclared>(StoragePolicy::IndependentOnly)
            .unwrap();
        world.finish_registration().unwrap();
        let before = world.read_change_tick();
        let drops = Arc::new(AtomicU32::new(0));
        let result = catch_unwind(AssertUnwindSafe(|| {
            let _ = world.entity_scope(|scope| {
                Ok(scope
                    .insert(
                        AllocationDomain(0),
                        CatchesRejection(Undeclared(Arc::clone(&drops))),
                    )?
                    .entity())
            });
        }));
        assert!(result.is_err());
        assert!(world.is_stopped());
        assert_eq!(world.read_change_tick(), before);
        assert_eq!(drops.load(Ordering::Relaxed), 1);
        assert!(
            world
                .entity_scope(|scope| Ok(scope.insert(AllocationDomain(0), ())?.entity()))
                .is_err()
        );
        world.close().unwrap();
        assert_eq!(drops.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn insert_locate_delete_and_flush_table_entity() {
        let mut world = World::new().unwrap();
        let position = world
            .register_component::<Position>(StoragePolicy::TableEligible)
            .unwrap();
        let archetype = world.register_table(&[position]).unwrap();
        world.finish_registration().unwrap();

        let values = (crate::bundle::ComponentValue(Position(7)),);
        let entity = world
            .entity_scope(|scope| {
                Ok(scope
                    .insert(pi_ecs_types::entity::AllocationDomain(0), values)?
                    .forget())
            })
            .unwrap();
        assert!(world.locate(entity).is_some());

        assert!(unsafe { world.entity_scope(|scope| scope.delete(entity)) }.unwrap());
        world.flush_destruction().unwrap();
        assert!(world.locate(entity).is_none());
    }

    #[test]
    fn alter_cross_table_publishes_and_moves_retained() {
        let mut world = World::new().unwrap();
        let position = world
            .register_component::<Position>(StoragePolicy::TableEligible)
            .unwrap();
        let velocity = world
            .register_component::<Velocity>(StoragePolicy::TableEligible)
            .unwrap();
        let source_table = world.register_table(&[position]).unwrap();
        let target_table = world.register_table(&[position, velocity]).unwrap();
        world.finish_registration().unwrap();

        let values = (crate::bundle::ComponentValue(Position(9)),);
        let entity = world
            .entity_scope(|scope| {
                Ok(scope
                    .insert(pi_ecs_types::entity::AllocationDomain(0), values)?
                    .forget())
            })
            .unwrap();

        let mut alteration = crate::alter::AlterState::new(&world, &[velocity], &[]).unwrap();
        let added = crate::bundle::ComponentValue(Velocity(4));
        world
            .entity_scope(|scope| Ok(scope.bind_alter(&mut alteration)?.alter(entity, added)))
            .unwrap()
            .unwrap();

        let location = world.locate(entity).unwrap();
        assert_eq!(location.archetype(), target_table);
        assert!(unsafe { world.entity_scope(|scope| scope.delete(entity)) }.unwrap());
        world.flush_destruction().unwrap();
        assert!(world.locate(entity).is_none());
    }

    #[test]
    fn archetype_column_follows_member_rows_through_alter_and_settle() {
        use crate::archetype::ComponentStorage;
        use crate::bundle::ComponentValue;
        use pi_ecs_types::entity::AllocationDomain;
        let mut world = World::new().unwrap();
        let position = world
            .register_component::<Position>(StoragePolicy::TableEligible)
            .unwrap();
        let velocity = world
            .register_component::<Velocity>(StoragePolicy::TableEligible)
            .unwrap();
        let tag = world
            .register_component::<IndependentTag>(StoragePolicy::IndependentOnly)
            .unwrap();
        let table = world.register_table(&[position]).unwrap();
        world.finish_registration().unwrap();
        let a = world
            .entity_scope(|scope| {
                Ok(scope
                    .insert(
                        AllocationDomain(0),
                        (ComponentValue(Position(1)), ComponentValue(Velocity(10))),
                    )?
                    .forget())
            })
            .unwrap();
        let b = world
            .entity_scope(|scope| {
                Ok(scope
                    .insert(
                        AllocationDomain(0),
                        (ComponentValue(Position(2)), ComponentValue(Velocity(20))),
                    )?
                    .forget())
            })
            .unwrap();
        let source = world.locate(a).unwrap().archetype();
        assert_eq!(source.table, table.table);
        assert!(matches!(
            world
                .storage
                .as_ref()
                .unwrap()
                .archetype(source)
                .unwrap()
                .layout()
                .storage_of(velocity)
                .unwrap(),
            ComponentStorage::LocalColumn(_)
        ));
        assert!(
            world
                .storage
                .as_ref()
                .unwrap()
                .independent(velocity)
                .is_none()
        );
        let mut alter = crate::alter::AlterState::new(&world, &[tag], &[]).unwrap();
        world
            .entity_scope(|scope| {
                let mut alter = scope.bind_alter(&mut alter)?;
                alter.alter(a, ComponentValue(IndependentTag(3)))
            })
            .unwrap();
        assert_ne!(source, world.locate(a).unwrap().archetype());
        world.compact_storage().unwrap();
        assert_eq!(world.locate(b).unwrap().archetype_row().index(), 0);
        assert_ne!(world.locate(b).unwrap().table_row(), 0);
        world
            .read_scope(|pin| {
                assert_eq!(pin.get::<Velocity>(a).unwrap().0, 10);
                assert_eq!(pin.get::<Velocity>(b).unwrap().0, 20);
            })
            .unwrap();
        world.close().unwrap();
    }

    #[test]
    fn alter_same_table_adds_independent_variant_member() {
        let mut world = World::new().unwrap();
        let position = world
            .register_component::<Position>(StoragePolicy::TableEligible)
            .unwrap();
        let tag = world
            .register_component::<IndependentTag>(StoragePolicy::IndependentOnly)
            .unwrap();
        let source_table = world.register_table(&[position]).unwrap();
        world.finish_registration().unwrap();
        let target_variant = world.register_archetype(&[position, tag]).unwrap();
        assert_eq!(target_variant.table, source_table.table);

        let values = (crate::bundle::ComponentValue(Position(8)),);
        let entity = world
            .entity_scope(|scope| {
                Ok(scope
                    .insert(pi_ecs_types::entity::AllocationDomain(0), values)?
                    .forget())
            })
            .unwrap();
        let sibling = world
            .entity_scope(|scope| {
                Ok(scope
                    .insert(
                        pi_ecs_types::entity::AllocationDomain(0),
                        crate::bundle::ComponentValue(Position(21)),
                    )?
                    .forget())
            })
            .unwrap();
        let old_row = world.locate(entity).unwrap().table_row();
        let sibling_row = world.locate(sibling).unwrap().table_row();
        let column = world
            .storage
            .as_ref()
            .unwrap()
            .table(source_table.table)
            .unwrap()
            .column_address(pi_ecs_storage::table::ColumnId(0))
            .unwrap();

        let mut alteration = crate::alter::AlterState::new(&world, &[tag], &[]).unwrap();
        let added = crate::bundle::ComponentValue(IndependentTag(12));
        world
            .entity_scope(|scope| {
                let mut alter = scope.bind_alter(&mut alteration)?;
                // SAFETY: the test reads only a different entity's retained slot.
                let view = unsafe { column.as_ref().bind_view() };
                let sibling = unsafe {
                    view.read(sibling_row as usize)
                        .as_non_null()
                        .cast::<Position>()
                        .as_ref()
                };
                assert_eq!(sibling.0, 21);
                alter.alter(entity, added)?;
                assert_eq!(sibling.0, 21);
                Ok(())
            })
            .unwrap();

        assert_eq!(world.locate(entity).unwrap().archetype(), target_variant);
        assert_eq!(world.locate(entity).unwrap().table_row(), old_row);
        assert!(unsafe { world.entity_scope(|scope| scope.delete(sibling)) }.unwrap());
        assert!(unsafe { world.entity_scope(|scope| scope.delete(entity)) }.unwrap());
        world.flush_destruction().unwrap();
        assert!(world.locate(entity).is_none());
    }

    #[test]
    fn alter_cross_table_drops_removed_component() {
        let mut world = World::new().unwrap();
        let position = world
            .register_component::<Position>(StoragePolicy::TableEligible)
            .unwrap();
        let dropped = world
            .register_component::<Dropped>(StoragePolicy::TableEligible)
            .unwrap();
        let source_table = world.register_table(&[position, dropped]).unwrap();
        let target_table = world.register_table(&[position]).unwrap();
        world.finish_registration().unwrap();

        let counter = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let values = (
            crate::bundle::ComponentValue(Position(2)),
            crate::bundle::ComponentValue(Dropped(counter.clone())),
        );
        let entity = world
            .entity_scope(|scope| {
                Ok(scope
                    .insert(pi_ecs_types::entity::AllocationDomain(0), values)?
                    .forget())
            })
            .unwrap();

        let mut alteration = crate::alter::AlterState::new(&world, &[], &[dropped]).unwrap();
        let empty = ();
        world
            .entity_scope(|scope| Ok(scope.bind_alter(&mut alteration)?.alter(entity, ())))
            .unwrap()
            .unwrap();

        assert_eq!(counter.load(std::sync::atomic::Ordering::Relaxed), 1);
        assert_eq!(world.locate(entity).unwrap().archetype(), target_table);
        assert!(unsafe { world.entity_scope(|scope| scope.delete(entity)) }.unwrap());
        world.flush_destruction().unwrap();
    }

    #[test]
    fn alter_appends_added_changed_and_removed_notices() {
        let mut world = World::new().unwrap();
        let position = world
            .register_component::<Position>(StoragePolicy::TableEligible)
            .unwrap();
        let velocity = world
            .register_component::<Velocity>(StoragePolicy::TableEligible)
            .unwrap();
        let dropped = world
            .register_component::<Dropped>(StoragePolicy::TableEligible)
            .unwrap();
        let source_table = world.register_table(&[position, dropped]).unwrap();
        let target_table = world.register_table(&[position, velocity]).unwrap();
        world.finish_registration().unwrap();

        let counter = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let values = (
            crate::bundle::ComponentValue(Position(1)),
            crate::bundle::ComponentValue(Dropped(counter.clone())),
        );
        let entity = world
            .entity_scope(|scope| {
                Ok(scope
                    .insert(pi_ecs_types::entity::AllocationDomain(0), values)?
                    .forget())
            })
            .unwrap();

        let mut added_reader = world
            .notifications
            .subscribe(velocity, crate::notification::NoticeKind::Added)
            .unwrap();
        let mut changed_reader = world
            .notifications
            .subscribe(velocity, crate::notification::NoticeKind::Changed)
            .unwrap();
        let mut removed_reader = world
            .notifications
            .subscribe(dropped, crate::notification::NoticeKind::Removed)
            .unwrap();

        let mut alteration =
            crate::alter::AlterState::new(&world, &[velocity], &[dropped]).unwrap();
        let added = crate::bundle::ComponentValue(Velocity(6));
        world
            .entity_scope(|scope| Ok(scope.bind_alter(&mut alteration)?.alter(entity, added)))
            .unwrap()
            .unwrap();

        let added_batch = world.notifications.read(&mut added_reader).unwrap();
        let added_header = added_batch.into_iter().next().unwrap();
        assert_eq!(added_header.entity, entity);
        let changed_batch = world.notifications.read(&mut changed_reader).unwrap();
        let changed_header = changed_batch.into_iter().next().unwrap();
        assert_eq!(changed_header.entity, entity);
        assert!(world.notifications.has_removed(dropped));
        let streams = &world.notifications.components[dropped.0 as usize];
        let removed = streams.removed.as_ref().unwrap().borrow();
        assert_eq!(removed.end().0, 1);
        assert_eq!(removed.len(), 1);
        drop(removed);
        let mut removed_batch = world
            .notifications
            .read_removed::<Dropped>(&world, &mut removed_reader)
            .unwrap();
        let removed_notice = removed_batch.next().unwrap();
        assert_eq!(removed_notice.header.entity, entity);
        assert!(std::sync::Arc::ptr_eq(&removed_notice.value.0, &counter));
        drop(removed_batch);
        world.notifications.unsubscribe(added_reader).unwrap();
        world.notifications.unsubscribe(changed_reader).unwrap();
        world.notifications.unsubscribe(removed_reader).unwrap();
        world.reclaim_notifications().unwrap();
        assert_eq!(counter.load(std::sync::atomic::Ordering::Relaxed), 1);
        let streams = &world.notifications.components[dropped.0 as usize];
        let removed = streams.removed.as_ref().unwrap().borrow();
        assert_eq!(removed.first().0, 1);
        assert_eq!(removed.len(), 0);
        drop(removed);
        assert!(unsafe { world.entity_scope(|scope| scope.delete(entity)) }.unwrap());
        world.flush_destruction().unwrap();
    }

    #[test]
    fn change_archetype_cross_table_moves_and_notifies() {
        let mut world = World::new().unwrap();
        let position = world
            .register_component::<Position>(StoragePolicy::TableEligible)
            .unwrap();
        let velocity = world
            .register_component::<Velocity>(StoragePolicy::TableEligible)
            .unwrap();
        let source_table = world.register_table(&[position]).unwrap();
        let target_table = world.register_table(&[position, velocity]).unwrap();
        world.finish_registration().unwrap();
        let mut reader = world
            .notifications
            .subscribe(velocity, crate::notification::NoticeKind::Added)
            .unwrap();

        let values = (crate::bundle::ComponentValue(Position(5)),);
        let entity = world
            .entity_scope(|scope| {
                Ok(scope
                    .insert(pi_ecs_types::entity::AllocationDomain(0), values)?
                    .forget())
            })
            .unwrap();

        let added = (crate::bundle::ComponentValue(Velocity(10)),);
        world
            .entity_scope(|scope| scope.change_archetype(entity, added, &[]))
            .unwrap();
        assert_eq!(world.locate(entity).unwrap().archetype(), target_table);
        let batch = world.notifications.read(&mut reader).unwrap();
        assert_eq!(batch.into_iter().next().unwrap().entity, entity);
        world.notifications.unsubscribe(reader).unwrap();
        assert!(unsafe { world.entity_scope(|scope| scope.delete(entity)) }.unwrap());
        world.flush_destruction().unwrap();
    }

    #[test]
    fn rc_structural_removal_preserves_table_value_and_identity() {
        for route in ["world", "alter", "query_alter"] {
            for subscribe in [false, true] {
                check_rc_structural_removal(route, subscribe);
            }
        }
    }

    fn check_rc_structural_removal(route: &str, subscribe: bool) {
        let mut world = World::new().unwrap();
        let keep = world
            .register_component::<Position>(StoragePolicy::TableEligible)
            .unwrap();
        let remove = world
            .register_component::<Dropped>(StoragePolicy::TableEligible)
            .unwrap();
        let source = world.register_table(&[keep, remove]).unwrap();
        let target = world.register_table(&[keep]).unwrap();
        world.finish_registration().unwrap();
        let counter = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let mut position = std::mem::ManuallyDrop::new(Position(71));
        let mut dropped = std::mem::ManuallyDrop::new(Dropped(counter.clone()));
        let storage = world.storage.as_mut().unwrap();
        let mut table = storage.table_mut(source.table).unwrap();
        let row = table.claim_row().unwrap();
        for (column, address, layout) in [
            (
                0,
                std::ptr::from_mut(&mut *position).cast(),
                std::alloc::Layout::new::<Position>(),
            ),
            (
                1,
                std::ptr::from_mut(&mut *dropped).cast(),
                std::alloc::Layout::new::<Dropped>(),
            ),
        ] {
            // SAFETY: the fixture owns one initialized value for each prepared column.
            unsafe {
                table
                    .column_mut(pi_ecs_storage::table::ColumnId(column))
                    .unwrap()
                    .insert_raw(row.index() as usize, address, layout)
            };
        }
        let location = EntityLocation::from_parts(0, 0, row.index(), source.table, source.variant);
        let entity = world
            .entities
            .allocate(pi_ecs_types::entity::AllocationDomain(0), location)
            .unwrap();
        table.publish_row(row, entity).unwrap();
        storage.append_member(source, entity, row).unwrap();
        let mut reader = subscribe.then(|| {
            world
                .notifications
                .subscribe(remove, crate::notification::NoticeKind::Removed)
                .unwrap()
        });
        match route {
            "world" => world
                .entity_scope(|scope| scope.change_archetype(entity, (), &[remove]))
                .unwrap(),
            "alter" => {
                let mut alter = crate::alter::AlterState::new(&world, &[], &[remove]).unwrap();
                world
                    .entity_scope(|scope| Ok(scope.bind_alter(&mut alter)?.alter(entity, ())))
                    .unwrap()
                    .unwrap();
            }
            "query_alter" => {
                use crate::{
                    access::{AccessTree, StructuralAccess},
                    alter::{AlterState, QueryAlterState},
                    change_detection::ChangeWindow,
                    query::QueryState,
                    query_data::Has,
                };
                struct MatchAll;
                // SAFETY: this fixture has no dynamic predicate or value access.
                unsafe impl crate::query::QueryFilter for MatchAll {
                    const IS_ARCHETYPAL: bool = true;
                    type State = ();
                    type FetchState = ();
                    type Fetch<'w> = crate::query::NoFilterFetch;
                    fn init_state(_: &World) -> Result<(), EcsError> {
                        Ok(())
                    }
                    fn declare_access(
                        _: &(),
                    ) -> Result<crate::query::QueryFilterDeclaration, EcsError>
                    {
                        <crate::query::NoFilter as crate::query::QueryFilter>::declare_access(&())
                    }
                    fn init_fetch_state(
                        _: &(),
                        _: crate::query_fetch::FetchScope,
                        _: &crate::query_fetch::FetchBinding<'_>,
                    ) -> Result<crate::query::FetchStateResult<()>, EcsError> {
                        Ok(crate::query::FetchStateResult::Ready(()))
                    }
                    unsafe fn prepare<'w>(
                        access: &crate::query_fetch::FetchAccess<'w>,
                        scope: crate::query_fetch::FetchScope,
                        _: &(),
                        _: &(),
                    ) -> Result<Self::Fetch<'w>, EcsError> {
                        unsafe {
                            <crate::query::NoFilter as crate::query::QueryFilter>::prepare(
                                access,
                                scope,
                                &(),
                                &(),
                            )
                        }
                    }
                }
                let query = QueryState::<Has<Dropped>, MatchAll>::new(&mut world).unwrap();
                let mut declaration = query.declaration().unwrap().to_access().unwrap();
                declaration.structure = StructuralAccess::Alter {
                    added: Box::new([]),
                    removed: Box::new([remove]),
                };
                let tree = AccessTree::Leaf(declaration);
                let mut state = QueryAlterState {
                    query,
                    alteration: AlterState::new(&world, &[], &[remove]).unwrap(),
                    added_order: Box::new([]),
                    sources: Box::new([]),
                };
                world
                    .schedule_scope(|world| {
                        let epoch = crate::unsafe_world_cell::UnsafeWorldCell::from_ref(world)
                            .archetype_revision()
                            .0;
                        // SAFETY: this is the sole leaf. Cursor results are consumed before the next operation.
                        unsafe {
                            let this_run = world.next_system_tick()?;
                            world.system_scope(&tree, epoch, |access| {
                                let access = access.refresh_alter(&mut state)?;
                                let mut alter = access
                                    .bind_alter::<_, _, (), crate::bundle::ComponentValue<Dropped>>(
                                        &mut state,
                                        ChangeWindow {
                                            last_run: None,
                                            this_run,
                                        },
                                    )?;
                                let mut cursor = alter.iter_mut();
                                assert_eq!(cursor.fetch_next(), Some(true));
                                cursor.alter(())?;
                                assert!(cursor.alter(()).is_err());
                                assert!(cursor.fetch_next().is_none());
                                Ok(())
                            })?
                        }
                    })
                    .unwrap();
                state.query.unregister_tracking(&mut world).unwrap();
            }
            _ => unreachable!(),
        }
        assert_eq!(world.locate(entity).unwrap().archetype(), target);
        assert_eq!(world.pin().unwrap().get::<Position>(entity).unwrap().0, 71);
        if let Some(mut reader) = reader.take() {
            assert_eq!(counter.load(std::sync::atomic::Ordering::Relaxed), 0);
            {
                let mut notices = world
                    .notifications
                    .read_removed::<Dropped>(&world, &mut reader)
                    .unwrap();
                let notice = notices.next().unwrap();
                assert_eq!(notice.header.entity, entity);
                assert_eq!(notice.header.tick, world.read_change_tick());
                assert!(std::sync::Arc::ptr_eq(&notice.value.0, &counter));
                assert!(notices.next().is_none());
            }
            world.notifications.unsubscribe(reader).unwrap();
            world.reclaim_notifications().unwrap();
        }
        assert_eq!(counter.load(std::sync::atomic::Ordering::Relaxed), 1);
        assert!(
            world
                .storage
                .as_ref()
                .unwrap()
                .row_entity(source.table, row)
                .is_none()
        );
        world.close().unwrap();
    }

    #[test]
    fn change_archetype_removes_and_drops_component() {
        let mut world = World::new().unwrap();
        let position = world
            .register_component::<Position>(StoragePolicy::TableEligible)
            .unwrap();
        let dropped = world
            .register_component::<Dropped>(StoragePolicy::TableEligible)
            .unwrap();
        let source_table = world.register_table(&[position, dropped]).unwrap();
        let target_table = world.register_table(&[position]).unwrap();
        world.finish_registration().unwrap();
        let counter = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let values = (
            crate::bundle::ComponentValue(Position(5)),
            crate::bundle::ComponentValue(Dropped(counter.clone())),
        );
        let entity = world
            .entity_scope(|scope| {
                Ok(scope
                    .insert(pi_ecs_types::entity::AllocationDomain(0), values)?
                    .forget())
            })
            .unwrap();

        let empty = ();
        world
            .entity_scope(|scope| scope.change_archetype(entity, empty, &[dropped]))
            .unwrap();
        assert_eq!(counter.load(std::sync::atomic::Ordering::Relaxed), 1);
        assert_eq!(world.locate(entity).unwrap().archetype(), target_table);
        assert!(unsafe { world.entity_scope(|scope| scope.delete(entity)) }.unwrap());
        world.flush_destruction().unwrap();
    }

    #[test]
    fn insert_appends_added_and_changed_notices() {
        let mut world = World::new().unwrap();
        let velocity = world
            .register_component::<Velocity>(StoragePolicy::TableEligible)
            .unwrap();
        let table = world.register_table(&[velocity]).unwrap();
        world.finish_registration().unwrap();
        let mut added_reader = world
            .notifications
            .subscribe(velocity, crate::notification::NoticeKind::Added)
            .unwrap();
        let mut changed_reader = world
            .notifications
            .subscribe(velocity, crate::notification::NoticeKind::Changed)
            .unwrap();

        let values = (crate::bundle::ComponentValue(Velocity(3)),);
        let entity = world
            .entity_scope(|scope| {
                Ok(scope
                    .insert(pi_ecs_types::entity::AllocationDomain(0), values)?
                    .forget())
            })
            .unwrap();

        let added_batch = world.notifications.read(&mut added_reader).unwrap();
        assert_eq!(added_batch.into_iter().next().unwrap().entity, entity);
        let changed_batch = world.notifications.read(&mut changed_reader).unwrap();
        assert_eq!(changed_batch.into_iter().next().unwrap().entity, entity);
        world.notifications.unsubscribe(added_reader).unwrap();
        world.notifications.unsubscribe(changed_reader).unwrap();
        assert!(unsafe { world.entity_scope(|scope| scope.delete(entity)) }.unwrap());
        world.flush_destruction().unwrap();
    }

    #[test]
    fn delete_appends_removed_notice() {
        let mut world = World::new().unwrap();
        let velocity = world
            .register_component::<Velocity>(StoragePolicy::TableEligible)
            .unwrap();
        let table = world.register_table(&[velocity]).unwrap();
        world.finish_registration().unwrap();
        let values = (crate::bundle::ComponentValue(Velocity(2)),);
        let entity = world
            .entity_scope(|scope| {
                Ok(scope
                    .insert(pi_ecs_types::entity::AllocationDomain(0), values)?
                    .forget())
            })
            .unwrap();

        let mut reader = world
            .notifications
            .subscribe(velocity, crate::notification::NoticeKind::Removed)
            .unwrap();
        assert!(unsafe { world.entity_scope(|scope| scope.delete(entity)) }.unwrap());
        world.flush_destruction().unwrap();
        let streams = &world.notifications.components[velocity.0 as usize];
        let removed = streams.removed.as_ref().unwrap().borrow();
        assert_eq!(removed.end().0, 1);
        assert_eq!(removed.len(), 1);
        drop(removed);
        world.notifications.unsubscribe(reader).unwrap();
        world.reclaim_notifications().unwrap();
        let streams = &world.notifications.components[velocity.0 as usize];
        assert_eq!(streams.removed.as_ref().unwrap().borrow().len(), 0);
    }

    #[test]
    fn insert_independent_component_and_flush() {
        let mut world = World::new().unwrap();
        let position = world
            .register_component::<Position>(StoragePolicy::TableEligible)
            .unwrap();
        let tag = world
            .register_component::<IndependentTag>(StoragePolicy::IndependentOnly)
            .unwrap();
        world.register_table(&[position]).unwrap();
        world.finish_registration().unwrap();
        let archetype = world.register_archetype(&[position, tag]).unwrap();

        let values = (
            crate::bundle::ComponentValue(Position(3)),
            crate::bundle::ComponentValue(IndependentTag(42)),
        );
        let entity = world
            .entity_scope(|scope| {
                Ok(scope
                    .insert(pi_ecs_types::entity::AllocationDomain(0), values)?
                    .forget())
            })
            .unwrap();

        world
            .entity_scope(|scope| {
                assert_eq!(scope.query::<&IndependentTag>(entity)?.0, 42);
                Ok(())
            })
            .unwrap();

        assert!(unsafe { world.entity_scope(|scope| scope.delete(entity)) }.unwrap());
        world.flush_destruction().unwrap();
        assert!(world.locate(entity).is_none());
    }

    #[test]
    fn builds_global_storage_before_freeze() {
        let mut registry = crate::registry::TypeRegistry::new();
        let position = registry
            .register_component::<Position>(StoragePolicy::TableEligible)
            .unwrap();
        let velocity = registry
            .register_component::<Velocity>(StoragePolicy::TableEligible)
            .unwrap();
        let table = registry.register_table(&[position]).unwrap();
        let storage = build_world_storage_inner(&registry, 2).unwrap();
        drop(storage);

        registry.freeze(2).unwrap();
        assert!(registry.table(table.table).is_some());
        let storage = build_world_storage_inner(&registry, 2).unwrap();
        assert!(storage.archetype(table).is_some());

        let plan = registry
            .plan_archetype(&storage, &[position, velocity])
            .unwrap();
        assert!(plan.is_new);
        let variant = registry.publish_archetype(&storage, plan).unwrap();
        assert_eq!(variant.table, table.table);
        assert!(variant.variant.0 > 0);
        assert!(storage.archetype(variant).is_some());

        assert!(
            registry
                .register_component::<Other>(StoragePolicy::TableEligible)
                .is_err()
        );
    }
}

impl World {
    // Call before borrowing any storage/resource tick slots. The root authorization
    // excludes live views of those fields; entity handles may remain live.
    pub(crate) unsafe fn maintain_change_ticks(root: *mut World) {
        use crate::change_detection::ChangeTick;
        let now = unsafe { (*root).change_tick };
        if now.wrapping_age(unsafe { (*root).last_tick_maintenance })
            < ChangeTick::MAINTENANCE_INTERVAL
        {
            return;
        }
        if let Some(storage) = unsafe { &mut (*root).storage } {
            storage.age_change_ticks(now);
        }
        for entry in unsafe { &mut (*root).resources.entries }
            .iter_mut()
            .flatten()
        {
            (entry.age_ticks)(entry.value.as_mut(), now);
        }
        let multi = unsafe { &mut (*root).multi_resources };
        for (entry, age) in multi.entries.iter_mut().zip(&multi.age_ticks) {
            age(entry.as_mut(), now);
        }
        unsafe {
            (*root).last_tick_maintenance = now;
            (*root).tick_maintenance_epoch = (*root)
                .tick_maintenance_epoch
                .checked_add(1)
                .expect("变化时钟维护代次耗尽");
        }
    }
}

impl crate::world::MaintenanceGuard<'_> {
    pub(super) fn drop_inner(&mut self) {
        use crate::world::AccessMode;
        if !self.completed
            || (!self.running
                && !self
                    .access
                    .mode
                    .transition(AccessMode::Maintaining, AccessMode::Idle))
        {
            self.access.stop();
        }
    }
}

impl World {
    pub(super) fn insert_plan_inner<B: crate::bundle::SystemBundle<Shape = B> + 'static>(
        world: &mut World,
    ) -> Result<crate::insert::InsertPlan<B>, EcsError> {
        use pi_ecs_types::error::{ErrorKind, classified_error};
        host_idle(world)?;
        let storage = world
            .storage
            .as_ref()
            .ok_or_else(|| classified_error(ErrorKind::InvalidState, "创建计划要求冻结存储"))?;
        let ordered_components = B::component_types()
            .iter()
            .map(|ty| {
                world
                    .registry
                    .component_ids
                    .get(ty)
                    .copied()
                    .ok_or_else(|| classified_error(ErrorKind::NotFound, "Bundle 组件未登记"))
            })
            .collect::<Result<Box<[_]>, _>>()?;
        let plan = world
            .registry
            .plan_archetype(storage, &ordered_components)?;
        let target = world.registry.publish_archetype(storage, plan)?;
        Ok(crate::insert::InsertPlan {
            world_binding: world.binding,
            layout_epoch: world.layout_epoch,
            target,
            ordered_components,
            shape: std::marker::PhantomData,
        })
    }

    pub(super) unsafe fn install_prepared_insert_inner<'w, B, I>(
        cell: crate::unsafe_world_cell::UnsafeWorldCell<'w>,
        plan: &crate::insert::InsertPlan<B>,
        domain: pi_ecs_types::entity::AllocationDomain,
        values: I,
    ) -> Result<crate::owned_entity::OwnedEntity<'w>, EcsError>
    where
        B: crate::bundle::SystemBundle<Shape = B> + 'static,
        I: crate::bundle::SystemBundle<Shape = B>,
    {
        unsafe {
            install_insert(
                cell,
                domain,
                Some(&plan.ordered_components),
                None,
                Some(plan.target),
                values,
            )
        }
    }
}
