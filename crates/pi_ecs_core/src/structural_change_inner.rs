use super::*;
use pi_ecs_storage::table::TableRow;
use pi_ecs_types::entity::EntityLocation;

pub(super) fn prepare_alter_inner(
    registry: &crate::registry::TypeRegistry,
    storage: &pi_ecs_storage::storage::WorldStorage,
    source: &crate::archetype::Archetype,
    added: &[ComponentId],
    removed: &[ComponentId],
) -> Result<crate::alter::AlterPlan, EcsError> {
    use pi_ecs_types::error::{ErrorKind, classified_error};
    let layout = source.layout();
    if added.is_empty() && removed.is_empty()
        || added.iter().any(|&id| layout.contains(id))
        || removed.windows(2).any(|pair| pair[0] >= pair[1])
        || !removed.iter().all(|&id| layout.contains(id))
    {
        return Err(classified_error(
            ErrorKind::InvalidInput,
            "严格增删与当前原型不符",
        ));
    }
    let components: Vec<_> = layout
        .component_ids()
        .filter(|id| !removed.contains(id))
        .chain(added.iter().copied())
        .collect();
    let target = registry.plan_archetype(storage, &components)?;
    let target_layout = target
        .archetype
        .as_ref()
        .or_else(|| {
            storage
                .archetype(target.id)
                .map(crate::archetype::Archetype::layout)
        })
        .expect("目标原型缺失");
    let transfers = layout
        .components()
        .map(|(component, source)| TransferComponent {
            component,
            source,
            target: target_layout.storage_of(component),
        })
        .collect();
    let mut additions: Vec<_> = added
        .iter()
        .copied()
        .map(|id| (id, target_layout.storage_of(id).expect("新增目标槽缺失")))
        .collect();
    additions.sort_unstable_by_key(|entry| entry.0);
    Ok(crate::alter::AlterPlan {
        source: source.id(),
        target,
        transfers,
        additions: additions.into_boxed_slice(),
    })
}

impl crate::alter::AlterPlan {
    fn addition(&self, id: ComponentId) -> ComponentStorage {
        self.additions[self
            .additions
            .binary_search_by_key(&id, |entry| entry.0)
            .expect("新增目标槽缺失")]
        .1
    }
}

pub(crate) unsafe fn execute_alter_inner<B: crate::bundle::Bundle>(
    cell: crate::unsafe_world_cell::UnsafeWorldCell<'_>,
    entity: Entity,
    added: &[ComponentId],
    values: B,
    removed: &[ComponentId],
    tick: crate::change_detection::ChangeTick,
    host: bool,
    prepared: Option<&crate::alter::AlterPlan>,
) -> Result<(), EcsError> {
    use crate::{
        archetype::ComponentStorage,
        bundle::{BundleContext, BundleWriter},
        world::AccessMode,
    };
    use pi_ecs_types::error::{ErrorKind, classified_error};
    let root = cell.pointer.as_ptr();
    // SAFETY: 原授权排除迁移源槽的冲突访问；新槽认领不会移动其他实体的活值。
    // 设计已确认：复用预备映射 → 认领目标槽 → 搬运并发布位置 → 退休旧行。
    unsafe {
        let access = &*std::ptr::addr_of!((*root).access);
        let mode = access.mode.get();
        let accepted = if host {
            matches!(mode, AccessMode::Idle | AccessMode::Maintaining)
        } else {
            matches!(mode, AccessMode::Maintaining | AccessMode::Running)
        };
        if !accepted {
            return Err(classified_error(
                ErrorKind::InvalidState,
                "结构移除缺少授权",
            ));
        }
        let entities = &*std::ptr::addr_of!((*root).entities);
        let location = {
            let identities = entities;
            identities.locate(entity).filter(|_| {
                identities
                    .counts(entity)
                    .is_some_and(|(strong, _)| strong > 0)
            })
        }
        .ok_or_else(|| classified_error(ErrorKind::NotFound, "结构移除要求存活实体"))?;
        let source = location.archetype();
        let registry = &*std::ptr::addr_of!((*root).registry);
        let storage = (&*std::ptr::addr_of!((*root).storage))
            .as_ref()
            .expect("冻结存储缺失");
        let fallback;
        let plan = if let Some(plan) = prepared {
            if plan.source != source {
                return Err(classified_error(ErrorKind::InvalidInput, "转换源已变化"));
            }
            plan
        } else {
            let source = storage.archetype(source).expect("活原型缺失");
            fallback = prepare_alter_inner(registry, storage, source, added, removed)?;
            &fallback
        };
        let mut guard = RemovalGuard {
            access,
            armed: false,
        };
        let mut removed_values = DetachedComponents {
            cell,
            values: Vec::with_capacity(removed.len()),
        };
        let target = if let Some(variant) =
            registry.find_archetype_id(plan.target.id.table, &plan.target.canonical)
        {
            variant
        } else {
            registry.publish_archetype(storage, plan.target.clone())?
        };
        let cross_table = target.table != source.table;
        let old_row = TableRow::new(location.table_row());
        let mut rows = storage.claim_migration_rows(target, (!cross_table).then_some(old_row))?;
        let row = rows.row();
        let member = rows.member();
        let mut independent = std::collections::BTreeMap::new();
        let independent_adds = plan.additions.iter().copied();
        let independent_moves = plan
            .transfers
            .iter()
            .filter(|slot| !matches!(slot.source, ComponentStorage::Independent))
            .filter_map(|slot| Some((slot.component, slot.target?)));
        for (id, kind) in independent_adds.chain(independent_moves) {
            if matches!(kind, ComponentStorage::Independent) {
                independent.insert(id, storage.claim_independent_insert(id, entity)?);
            }
        }
        guard.armed = true;
        let restore_idle = mode == AccessMode::Idle;
        if restore_idle {
            access.mode.set(AccessMode::Maintaining);
        }
        let mut install = UnpublishedBundle {
            world: cell,
            provisional_entity: None,
            slots: Vec::with_capacity(added.len()),
            written: 0,
        };
        let mut types = Vec::with_capacity(added.len());
        let mut layouts = Vec::with_capacity(added.len());
        let mut targets = Vec::with_capacity(added.len());
        for &id in added {
            let info = registry.component(id).expect("新增组件登记缺失");
            let source = plan.addition(id);
            let pointer = match source {
                ComponentStorage::TableColumn(column) => rows.slot(false, column),
                ComponentStorage::LocalColumn(column) => rows.slot(true, column),
                ComponentStorage::Independent => independent.get(&id).map(|slot| slot.value()),
            }
            .expect("新增组件目标空槽缺失");
            types.push(info.type_id);
            layouts.push(info.layout);
            targets.push(pointer);
            install.slots.push((id, pointer));
        }
        values.write(&mut BundleWriter {
            world: cell,
            context: BundleContext {
                entities,
                pending: &*std::ptr::addr_of!((*root).pending_destruction),
                access,
            },
            components: added,
            types: &types,
            layouts: &layouts,
            targets: &targets,
            written: &mut install.written,
        });
        let mode = access.mode.get();
        assert!(
            matches!(mode, AccessMode::Maintaining | AccessMode::Running)
                && install.written == added.len(),
            "新增 Bundle 未按声明完整写入"
        );
        // A safe Bundle may drop its own strong handle to this entity
        // while writing. Check before detaching any source responsibility.
        assert!(
            entities
                .counts(entity)
                .is_some_and(|(strong, _)| strong > 0),
            "新增 Bundle 写入期间源实体已归零",
        );
        // If a storage invariant fails during ownership transfer, neither row can
        // be interpreted by shutdown. Stop and abort rather than scan a partial row.
        let commit = IncompleteRemoval { access };
        // No callbacks run during transfer. Concurrent append may grow a
        // backing buffer, but cannot relocate any borrowed slot.
        for transfer in &plan.transfers {
            let component = transfer.component;
            let source_kind = transfer.source;
            let target_source = transfer.target;
            if matches!(
                (source_kind, target_source),
                (
                    ComponentStorage::Independent,
                    Some(ComponentStorage::Independent)
                )
            ) || !cross_table && matches!(source_kind, ComponentStorage::TableColumn(_))
            {
                continue;
            }
            let (pointer, ticks) = match source_kind {
                ComponentStorage::TableColumn(column) => {
                    let index = old_row.index() as usize;
                    let column = storage
                        .table(source.table)
                        .unwrap()
                        .column_address(column)
                        .unwrap();
                    let column = column.as_ref();
                    (
                        column.prepared_slot(index).unwrap(),
                        column.bind_view().ticks(index),
                    )
                }
                ComponentStorage::LocalColumn(column) => {
                    let index = location.archetype_row().index() as usize;
                    let column = storage.archetype_column_address(source, column).unwrap();
                    let column = column.as_ref();
                    (
                        column.prepared_slot(index).unwrap(),
                        column.bind_view().ticks(index),
                    )
                }
                ComponentStorage::Independent => storage
                    .detach_independent_slot(component, entity)
                    .expect("活独立槽缺失"),
            };
            let info = registry.component(component).expect("组件登记缺失");
            if let Some(kind) = target_source {
                let (destination, column) = match kind {
                    ComponentStorage::TableColumn(column) => {
                        (rows.slot(false, column).unwrap(), Some((false, column)))
                    }
                    ComponentStorage::LocalColumn(column) => {
                        (rows.slot(true, column).unwrap(), Some((true, column)))
                    }
                    ComponentStorage::Independent => {
                        (independent.get(&component).unwrap().value(), None)
                    }
                };
                if info.layout.size() != 0 {
                    std::ptr::copy_nonoverlapping(
                        pointer.as_ptr(),
                        destination.as_ptr(),
                        info.layout.size(),
                    );
                }
                if let Some((local, column)) = column {
                    rows.set_ticks(local, column, ticks);
                } else {
                    independent.remove(&component).unwrap().publish(ticks);
                }
            } else {
                removed_values.values.push((info, Some(pointer)));
            }
        }
        for &id in added {
            let source = plan.addition(id);
            let demand = registry.component(id).unwrap().tracking;
            let ticks = pi_ecs_types::change_detection::ComponentTicks {
                added: demand.added_tick.then_some(tick),
                changed: demand.changed_tick.then_some(tick),
            };
            match source {
                ComponentStorage::TableColumn(column) => rows.set_ticks(false, column, ticks),
                ComponentStorage::LocalColumn(column) => rows.set_ticks(true, column, ticks),
                ComponentStorage::Independent => independent.remove(&id).unwrap().publish(ticks),
            }
        }
        rows.publish(entity);
        let target_location = EntityLocation::from_parts(
            location.partition().0,
            member,
            row.index(),
            target.table,
            target.variant,
        );
        entities
            .relocate(entity, target_location)
            .expect("结构移除丢失原身份");
        storage.retire_migration_rows(
            source,
            location.archetype_row().index(),
            cross_table.then_some(old_row),
        );
        if host {
            std::ptr::addr_of_mut!((*root).change_tick).write(tick);
        }
        install.written = 0;
        std::mem::forget(commit);
        let notifications = &*std::ptr::addr_of!((*root).notifications);
        for &id in added {
            use crate::notification::NoticeKind;
            notifications.append_change(id, NoticeKind::Added, entity, tick);
            notifications.append_change(id, NoticeKind::Changed, entity, tick);
        }
        let context = removed_values.context();
        for (info, pointer) in &mut removed_values.values {
            let value = pi_ecs_storage::ptr::OwningPtr::from_raw(pointer.expect("移除责任缺失"));
            let result = notifications.append_removed(info.id, entity, tick, value);
            *pointer = None;
            if let Err(value) = result {
                crate::destruction::release_value(&context, info, value);
            }
        }
        if restore_idle {
            access.mode.set(AccessMode::Idle);
        }
        guard.armed = false;
        Ok(())
    }
}

impl Drop for UnpublishedBundle<'_> {
    fn drop(&mut self) {
        if self.provisional_entity.is_none() && self.written == 0 {
            return;
        }
        let root = self.world.pointer.as_ptr();
        // SAFETY: these slots were never published; the original allocation
        // and registry survive this guard and no dynamic borrow spans release.
        unsafe {
            (&*std::ptr::addr_of!((*root).access))
                .mode
                .set(crate::world::AccessMode::Stopped);
            let registry = &*std::ptr::addr_of!((*root).registry);
            let context = crate::destruction::ReleaseContext {
                world: self.world,
                mode: crate::destruction::ReleaseMode::Normal,
            };
            for &(id, pointer) in &self.slots[..self.written] {
                let info = registry.component(id).expect("未发布组件无登记");
                crate::destruction::release_value(
                    &context,
                    info,
                    pi_ecs_storage::ptr::OwningPtr::from_raw(pointer),
                );
            }
            if let Some(entity) = self.provisional_entity.take() {
                (&*std::ptr::addr_of!((*root).entities)).discard_unpublished_insert(entity);
            }
        }
    }
}

impl Drop for IncompleteRemoval<'_> {
    fn drop(&mut self) {
        self.access.mode.set(crate::world::AccessMode::Stopped);
        std::process::abort();
    }
}

impl Drop for RemovalGuard<'_> {
    fn drop(&mut self) {
        if self.armed {
            self.access.mode.set(crate::world::AccessMode::Stopped);
        }
    }
}

impl<'w> DetachedComponents<'_, 'w> {
    fn context(&self) -> crate::destruction::ReleaseContext<'w> {
        crate::destruction::ReleaseContext {
            world: self.cell,
            mode: crate::destruction::ReleaseMode::Normal,
        }
    }
}

impl Drop for DetachedComponents<'_, '_> {
    fn drop(&mut self) {
        let context = self.context();
        for (info, pointer) in &mut self.values {
            if let Some(pointer) = pointer.take() {
                // SAFETY: these slots were detached once and never handed to Removed.
                unsafe {
                    let root = self.cell.pointer.as_ptr();
                    (&*std::ptr::addr_of!((*root).access))
                        .mode
                        .set(crate::world::AccessMode::Stopped);
                    crate::destruction::release_value(
                        &context,
                        info,
                        pi_ecs_storage::ptr::OwningPtr::from_raw(pointer),
                    );
                }
            }
        }
    }
}
