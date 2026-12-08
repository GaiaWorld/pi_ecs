//! 物理所有权组装配对芯；不依赖逻辑注册表或其他配对芯。
use super::DirtyColumn;
use crate::column::Column;

#[cfg(test)]
mod shutdown_take_tests {
    use super::*;
    use pi_ecs_types::{
        component::ComponentId,
        entity::{Entity, KeyData},
    };
    use std::{alloc::Layout, mem::ManuallyDrop, ptr::NonNull};
    static ZST_DROPS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    struct Zst;
    impl Drop for Zst {
        fn drop(&mut self) {
            ZST_DROPS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
    }
    // Seam: WorldStorage::take_one_independent_for_shutdown_raw，真实 plain/tracked 安装及 prepare 空洞。
    #[test]
    fn shutdown_take_interleaved_prepares_and_zst_are_each_owned_once() {
        let mut world = WorldStorage::new(
            Box::new([]),
            vec![
                Some(IndependentStorage::new(ComponentId(0), Layout::new::<String>()).unwrap()),
                None,
                Some(IndependentStorage::new(ComponentId(2), Layout::new::<Zst>()).unwrap()),
            ]
            .into_boxed_slice(),
        )
        .unwrap();
        let entity = |n| Entity::from(KeyData::new(n, 1));
        for n in [0, 2, 4] {
            world
                .prepare_independent(ComponentId(0), entity(n))
                .unwrap();
        }
        world
            .apply_tracking(
                &[crate::storage::TrackingTarget {
                    component: ComponentId(0),
                    added: true,
                    changed: true,
                }],
                pi_ecs_types::change_detection::ChangeTick::new(
                    std::num::NonZeroU32::new(2).unwrap(),
                ),
            )
            .unwrap();
        for n in [1, 3] {
            world
                .prepare_independent_tracked(ComponentId(0), entity(n))
                .unwrap();
            let mut value = ManuallyDrop::new(format!("value-{n}"));
            world.insert_independent_tracked(
                ComponentId(0),
                entity(n),
                unsafe { crate::ptr::OwningPtr::from_raw(NonNull::from(&mut *value).cast()) },
                pi_ecs_types::change_detection::ComponentTicks {
                    added: Some(pi_ecs_types::change_detection::ChangeTick::new(
                        std::num::NonZeroU32::new(2).unwrap(),
                    )),
                    changed: Some(pi_ecs_types::change_detection::ChangeTick::new(
                        std::num::NonZeroU32::new(2).unwrap(),
                    )),
                },
            );
        }
        for n in 0..4 {
            world
                .prepare_independent(ComponentId(2), entity(n))
                .unwrap();
        }
        for n in [0, 2] {
            let mut value = ManuallyDrop::new(Zst);
            world.insert_independent(ComponentId(2), entity(n), unsafe {
                crate::ptr::OwningPtr::from_raw(NonNull::from(&mut *value).cast())
            });
        }
        let root = world.independent_address(ComponentId(0)).unwrap();
        let mut strings = Vec::new();
        let mut zst = 0;
        while let Some((id, pointer)) = unsafe { world.take_one_independent_for_shutdown_raw() } {
            if id == ComponentId(0) {
                strings.push(unsafe { pointer.cast::<String>().as_ptr().read() });
            } else {
                assert_eq!(id, ComponentId(2));
                assert_eq!(ZST_DROPS.load(std::sync::atomic::Ordering::SeqCst), zst);
                unsafe { pointer.cast::<Zst>().as_ptr().drop_in_place() };
                zst += 1;
            }
        }
        strings.sort();
        assert_eq!(strings, ["value-1", "value-3"]);
        assert_eq!(zst, 2);
        assert_eq!(ZST_DROPS.load(std::sync::atomic::Ordering::SeqCst), 2);
        assert!(unsafe { world.take_one_independent_for_shutdown_raw() }.is_none());
        assert_eq!(world.independent_address(ComponentId(0)).unwrap(), root);
        for n in [1, 3] {
            assert!(
                world
                    .independent(ComponentId(0))
                    .unwrap()
                    .get(entity(n))
                    .is_none()
            );
        }
    }
}
impl WorldStorage {
    pub(super) unsafe fn take_one_independent_for_shutdown_raw_inner(
        &mut self,
    ) -> Option<(pi_ecs_types::component::ComponentId, std::ptr::NonNull<u8>)> {
        for slot in self.independent.iter() {
            // SAFETY: shutdown has exclusive access and all views are finished.
            let set = unsafe { &mut *slot.get() };
            if let Some(pointer) = set.take_one_for_shutdown() {
                return Some((set.component(), pointer));
            }
        }
        None
    }
}

#[cfg(test)]
mod capacity_tests {
    use super::*;

    #[test]
    fn dirty_queue_tracks_table_and_archetype_columns_once_per_spill() {
        use crate::{
            column::Column,
            table::{ColumnId, TableLayout},
        };
        use pi_ecs_types::{
            component::ComponentId,
            entity::{Entity, KeyData, TableId, VariantId},
        };
        use std::alloc::Layout;
        let base = ArchetypeId {
            table: TableId(0),
            variant: VariantId(0),
        };
        let variant = ArchetypeId {
            variant: VariantId(1),
            ..base
        };
        let layout = TableLayout::new(base.table, Box::new([ComponentId(0)])).unwrap();
        let column = |id| Column::new(ComponentId(id), Layout::new::<u64>()).unwrap();
        let table = Table::new(&layout, Box::new([column(0)])).unwrap();
        let mut world = WorldStorage::new(Box::new([table]), Box::new([])).unwrap();
        unsafe {
            world
                .prepare_archetype_with_columns(variant, Box::new([column(1)]))
                .unwrap()
        };
        let table_root = world
            .table(base.table)
            .unwrap()
            .column_address(ColumnId(0))
            .unwrap();
        let local_root = world
            .archetype_column_address(variant, ColumnId(0))
            .unwrap();
        let mut world = Box::new(world);
        for i in 0..34u32 {
            let entity = Entity::from(KeyData::new(i, 1));
            if i == 0 {
                world
                    .table_mut(base.table)
                    .unwrap()
                    .column_mut(ColumnId(0))
                    .unwrap()
                    .prepare(0)
                    .unwrap();
                world
                    .archetype_column_mut(variant, ColumnId(0))
                    .unwrap()
                    .prepare(0)
                    .unwrap();
                assert_eq!(world.dirty_columns.len(), 2);
            }
            let row = world.table_mut(base.table).unwrap().claim_row().unwrap();
            world.prepare_archetype_row(variant, i as usize).unwrap();
            let mut value = u64::from(i);
            unsafe {
                world
                    .table_mut(base.table)
                    .unwrap()
                    .column_mut(ColumnId(0))
                    .unwrap()
                    .insert_raw(
                        i as usize,
                        std::ptr::from_mut(&mut value).cast(),
                        Layout::new::<u64>(),
                    );
                world
                    .archetype_column_mut(variant, ColumnId(0))
                    .unwrap()
                    .insert_raw(
                        i as usize,
                        std::ptr::from_mut(&mut value).cast(),
                        Layout::new::<u64>(),
                    );
            }
            world.append_member(variant, entity, row).unwrap();
            world
                .table_mut(base.table)
                .unwrap()
                .publish_row(row, entity)
                .unwrap();
            if i == 1 || i == 32 {
                assert_eq!(world.dirty_columns.len(), 2);
                assert!(world.compact().unwrap().is_empty());
                assert!(world.dirty_columns.is_empty());
                for root in [table_root, local_root] {
                    // No value view survived settle; the cached descriptor root did.
                    let col = unsafe { root.as_ref() };
                    assert!(col.buffer.contiguous_len() > i as usize);
                    assert_eq!(
                        unsafe { col.buffer.get(i as usize).unwrap().cast::<u64>().read() },
                        u64::from(i)
                    );
                }
            } else if i > 1 {
                assert!(world.dirty_columns.is_empty());
            }
        }
    }
    #[test]
    fn member_limit_rejects_before_allocating_or_reusing_holes() {
        let id = ArchetypeId {
            table: pi_ecs_types::entity::TableId(0),
            variant: pi_ecs_types::entity::VariantId(0),
        };
        let layout = crate::table::TableLayout::new(id.table, Box::new([])).unwrap();
        let mut world = WorldStorage::new(
            vec![Table::new(&layout, Box::new([])).unwrap()].into_boxed_slice(),
            Box::new([]),
        )
        .unwrap();
        world.tables[0]
            .get_mut()
            .variants
            .get_mut(0)
            .unwrap()
            .rows
            .members = pi_append_vec::AppendVec::default();
        let members = &world.tables[0].get_mut().variants.get(0).unwrap().rows;
        for _ in 0..(1 << 20) {
            members.push_member(<pi_ecs_types::entity::Entity as pi_null::Null>::null());
        }
        assert!(
            world
                .append_member(
                    id,
                    pi_ecs_types::entity::Entity::from(pi_ecs_types::entity::KeyData::new(0, 1)),
                    TableRow::new(0)
                )
                .is_err()
        );
        assert_eq!(
            world.tables[0]
                .get_mut()
                .variants
                .get(0)
                .unwrap()
                .rows
                .members
                .len(),
            1 << 20
        );
        assert!(
            world.tables[0]
                .get_mut()
                .variants
                .get(0)
                .unwrap()
                .table_rows
                .get(0)
                .is_none()
        );
    }
}

impl super::WorldStorage {
    /// Returns the raw destination of a prepared but unpublished independent slot.
    pub fn prepared_independent_slot(
        &mut self,
        component: pi_ecs_types::component::ComponentId,
        entity: pi_ecs_types::entity::Entity,
    ) -> Option<std::ptr::NonNull<u8>> {
        let slot = self.independent_slot(component.0 as usize)?;
        // SAFETY: maintenance is exclusive and the slot cannot be replaced.
        unsafe { &mut *slot.get() }.prepared_value_slot(entity)
    }

    /// Publishes a independent value written in place.
    ///
    /// # Safety
    /// The slot must hold a fully initialized value of the registered type and
    /// have no conflicting views. The caller transfers its unique responsibility.
    pub unsafe fn publish_prepared_independent(
        &mut self,
        component: pi_ecs_types::component::ComponentId,
        entity: pi_ecs_types::entity::Entity,
        ticks: pi_ecs_types::change_detection::ComponentTicks,
    ) {
        let slot = self
            .independent_slot(component.0 as usize)
            .expect("独立存储组件未登记");
        // SAFETY: same slot and responsibility as the caller's proof.
        unsafe { (&mut *slot.get()).publish_prepared_value(entity, ticks) }
    }

    pub(super) fn prepare_independent_tracked_inner(
        &mut self,
        component: pi_ecs_types::component::ComponentId,
        entity: pi_ecs_types::entity::Entity,
    ) -> Result<(), pi_ecs_types::error::EcsError> {
        let slot = self.independent_slot(component.0 as usize).ok_or_else(|| {
            error(
                pi_ecs_types::error::ErrorKind::NotFound,
                "独立存储组件未登记",
            )
        })?;
        // SAFETY: 独占维护期间短借固定分配体，无运行视图或结果。
        unsafe { &mut *slot.get() }.prepare_tracked(entity)
    }

    pub(super) fn independent_ticks_inner(
        &self,
        component: pi_ecs_types::component::ComponentId,
        entity: pi_ecs_types::entity::Entity,
    ) -> Option<pi_ecs_types::change_detection::ComponentTicks> {
        self.independent(component)?.ticks(entity)
    }
    pub(super) fn insert_independent_tracked_inner(
        &mut self,
        component: pi_ecs_types::component::ComponentId,
        entity: pi_ecs_types::entity::Entity,
        value: crate::ptr::OwningPtr<'_>,
        ticks: pi_ecs_types::change_detection::ComponentTicks,
    ) {
        let slot = self
            .independent_slot(component.0 as usize)
            .expect("独立存储组件必须已登记");
        // SAFETY: 独占结构安装期，源责任和冻结视图约束沿用原入口，不替换容器。
        unsafe { &mut *slot.get() }.insert_tracked(entity, value, ticks)
    }
}
impl super::TableMaintenance<'_> {
    /// Returns an uninitialized slot in a claimed, unpublished row.
    pub fn claimed_column_slot(
        &mut self,
        row: TableRow,
        column: crate::table::ColumnId,
    ) -> Option<std::ptr::NonNull<u8>> {
        self.table.claimed_column_slot(row, column)
    }
}

use crate::{
    archetype::{Archetype, ArchetypeLayout},
    independent_storage::IndependentStorage,
    storage::WorldStorage,
    table::{Table, TableRow},
};
use pi_ecs_types::{entity::ArchetypeId, error::EcsError};

fn error(kind: pi_ecs_types::error::ErrorKind, message: &str) -> EcsError {
    pi_ecs_types::error::classified_error(kind, message)
}

impl WorldStorage {
    pub(super) fn published_rows_inner(
        &self,
        table: pi_ecs_types::entity::TableId,
    ) -> Result<u32, EcsError> {
        let table = self
            .table(table)
            .ok_or_else(|| error(pi_ecs_types::error::ErrorKind::NotFound, "Table 未登记"))?;
        { Ok(table.published_rows() as u32) }
    }
    pub(super) fn row_entity_inner(
        &self,
        table: pi_ecs_types::entity::TableId,
        row: TableRow,
    ) -> Option<pi_ecs_types::entity::Entity> {
        self.table(table)?.rows.entity(row.index() as usize)
    }
    pub(super) fn member_len_inner(&self, id: ArchetypeId) -> Result<u32, EcsError> {
        let variant = self
            .table(id.table)
            .and_then(|table| table.variants.get(usize::from(id.variant)))
            .ok_or_else(|| error(pi_ecs_types::error::ErrorKind::NotFound, "原型未登记"))?;
        Ok(variant.rows.members.len() as u32)
    }
    pub(super) fn member_inner(
        &self,
        id: ArchetypeId,
        row: u32,
    ) -> Option<crate::storage::MemberLocation> {
        let variant = self
            .table(id.table)?
            .variants
            .get(usize::from(id.variant))?;
        if row as usize >= variant.rows.members.len() {
            return None;
        }
        Some(crate::storage::MemberLocation {
            entity: variant.rows.entity(row as usize)?,
            table_row: *variant.table_rows.get(row as usize)?,
        })
    }
    pub(super) fn apply_tracking_inner(
        &mut self,
        targets: &[crate::storage::TrackingTarget],
        tick: pi_ecs_types::change_detection::ChangeTick,
    ) -> Result<(), EcsError> {
        // 全部替代元数据由临时计划拥有，准备失败不会触及旧开关或旧 tick。
        let mut columns = Vec::new();
        let mut independent = Vec::new();
        for (index, target) in targets.iter().enumerate() {
            if targets[..index]
                .iter()
                .any(|old| old.component == target.component)
            {
                return Err(error(
                    pi_ecs_types::error::ErrorKind::InvalidInput,
                    "追踪目标重复",
                ));
            }
            let mut found = (target.component.0 as usize) < self.independent_indices.len();
            for table in self.tables() {
                for (column_index, slot) in table.rows.columns.iter().enumerate() {
                    // SAFETY: 独占维护；准备期仅短读容器元数据。
                    let column = unsafe { &*slot.get() };
                    if column.component != target.component {
                        continue;
                    }
                    found = true;
                    let prepare = |enabled: bool,
                                   old: &Option<
                        pi_arr::Arr<Option<pi_ecs_types::change_detection::ChangeTick>>,
                    >| {
                        if !enabled || old.is_some() {
                            return None;
                        }
                        let mut array = pi_arr::Arr::with_capacity(
                            table.published_rows()
                                + table
                                    .rows
                                    .pending_rows
                                    .lock()
                                    .expect("Table 行队列已损坏")
                                    .len(),
                        );
                        for (row, entity) in table.rows.members.iter().enumerate() {
                            if crate::entity_columns::EntityColumns::decode_member(entity).is_some()
                            {
                                *array.get_mut(row).unwrap() = Some(tick);
                            }
                        }
                        Some(array)
                    };
                    let added = prepare(target.added, &column.added);
                    let changed = prepare(target.changed, &column.changed);
                    columns.push((
                        ArchetypeId {
                            table: table.layout.id(),
                            variant: pi_ecs_types::entity::VariantId(0),
                        },
                        column_index,
                        target.added,
                        target.changed,
                        added,
                        changed,
                    ));
                }
            }
            for table in self.tables() {
                for variant in table.variants.iter() {
                    for (index, slot) in variant.rows.columns.iter().enumerate() {
                        let column = unsafe { &*slot.get() };
                        if column.component != target.component {
                            continue;
                        }
                        found = true;
                        let prepare = |enabled: bool, exists: bool| {
                            if !enabled || exists {
                                return None;
                            }
                            let mut array = pi_arr::Arr::with_capacity(variant.rows.members.len());
                            for row in 0..variant.rows.members.len() {
                                if variant.rows.entity(row).is_some() {
                                    *array.get_mut(row).unwrap() = Some(tick);
                                }
                            }
                            Some(array)
                        };
                        columns.push((
                            variant.id(),
                            index,
                            target.added,
                            target.changed,
                            prepare(target.added, column.added.is_some()),
                            prepare(target.changed, column.changed.is_some()),
                        ));
                    }
                }
            }
            if let Some(slot) = self.independent_slot(target.component.0 as usize) {
                found = true;
                // SAFETY: 准备期只读旧状态，替代数组私有。
                let set = unsafe { &*slot.get() };
                let added = if target.added && set.added.is_none() {
                    Some(set.prepare_tracking(tick)?)
                } else {
                    None
                };
                let changed = if target.changed && set.changed.is_none() {
                    Some(set.prepare_tracking(tick)?)
                } else {
                    None
                };
                independent.push((
                    target.component.0 as usize,
                    target.added,
                    target.changed,
                    added,
                    changed,
                ));
            }
            if !found {
                return Err(error(
                    pi_ecs_types::error::ErrorKind::NotFound,
                    "追踪组件无物理存储",
                ));
            }
        }
        // 提交只有元数据所有权移动/释放，无分配、无业务值操作。
        for (table, column, added_enabled, changed_enabled, added, changed) in columns {
            // SAFETY: 独占维护结束所有视图；不替换稳定 Column。
            let column =
                unsafe { &mut *self.column_slot(table, column).expect("追踪列缺失").get() };
            if !added_enabled {
                column.added = None;
            } else if let Some(array) = added {
                column.added = Some(array);
            }
            if !changed_enabled {
                column.changed = None;
            } else if let Some(array) = changed {
                column.changed = Some(array);
            }
        }
        for (component, added_enabled, changed_enabled, added, changed) in independent {
            // SAFETY: 同上，只切换固定容器内部的追踪数组。
            let set = unsafe {
                &mut *self
                    .independent_slot(component)
                    .expect("已验证独立存储后端")
                    .get()
            };
            if !added_enabled {
                set.added = None;
            } else if let Some(array) = added {
                set.added = Some(array);
            }
            if !changed_enabled {
                set.changed = None;
            } else if let Some(array) = changed {
                set.changed = Some(array);
            }
        }
        Ok(())
    }
    pub(super) fn compact_inner(
        &mut self,
    ) -> Result<Vec<crate::storage::CompactedLocation>, EcsError> {
        use crate::compact::RowCompactionPlan;
        use crate::storage::CompactedLocation;
        let exhausted = || {
            error(
                pi_ecs_types::error::ErrorKind::ResourceExhausted,
                "整理计划容量不足",
            )
        };
        let mut plans = Vec::new();
        plans
            .try_reserve(self.tables.len())
            .map_err(|_| exhausted())?;
        let mut member_plans = Vec::new();
        let mut result = Vec::new();
        // 首先完成所有动作、映射和最终交接记录。此阶段完全不修改旧物理状态。
        for (table_index, table) in self.tables().enumerate() {
            if !table
                .rows
                .pending_rows
                .lock()
                .expect("Table 行队列已损坏")
                .is_empty()
            {
                return Err(error(
                    pi_ecs_types::error::ErrorKind::InvalidInput,
                    "整理前须撤销未发布准备行",
                ));
            }
            if !table.rows.has_removals() && !table.variants.iter().any(|v| v.rows.has_removals()) {
                continue;
            }
            let plan = RowCompactionPlan::build(&table.rows).map_err(|_| exhausted())?;
            for (variant_index, variant) in table.variants.iter().enumerate() {
                if plan.moves.is_empty() && !variant.rows.has_removals() {
                    continue;
                }
                let members = RowCompactionPlan::build(&variant.rows).map_err(|_| exhausted())?;
                let mut record = |old_row: usize, new_row: usize| -> Result<(), EcsError> {
                    let entity = variant.rows.entity(old_row).expect("活成员缺失");
                    let table_row = *variant.table_rows.get(old_row).expect("成员表行缺失");
                    if table.rows.entity(table_row.index() as usize) != Some(entity) {
                        return Err(error(
                            pi_ecs_types::error::ErrorKind::Internal,
                            "成员与 Table 完整身份不一致",
                        ));
                    }
                    let final_row = plan.relocated(table_row);
                    if old_row != new_row || final_row != table_row {
                        result.try_reserve(1).map_err(|_| exhausted())?;
                        result.push(CompactedLocation {
                            entity,
                            archetype: variant.id(),
                            table_row: final_row,
                            archetype_row: new_row as u32,
                        });
                    }
                    Ok(())
                };
                if !plan.moves.is_empty() {
                    // Shared Table rows may be referenced by any variant.
                    let mut moves = members.moves.iter().peekable();
                    for row in 0..members.len {
                        if moves
                            .peek()
                            .is_some_and(|step| step.target.index() as usize == row)
                        {
                            let step = moves.next().expect("target checked");
                            record(step.source.index() as usize, row)?;
                        } else {
                            record(row, row)?;
                        }
                    }
                } else {
                    for step in &members.moves {
                        record(step.source.index() as usize, step.target.index() as usize)?;
                    }
                }
                member_plans.try_reserve(1).map_err(|_| exhausted())?;
                member_plans.push((table_index, variant_index, members));
            }
            plans.push((table_index, plan));
        }
        // Prepare all destination buffers before moving any live row.
        let queue = &self.dirty_columns;
        let mut compactions = Vec::new();
        compactions
            .try_reserve(queue.len())
            .map_err(|_| exhausted())?;
        for &dirty in queue.iter() {
            let column = unsafe {
                &*self
                    .column_slot(dirty.archetype, dirty.column.0 as usize)
                    .expect("脏列缺失")
                    .get()
            };
            let len = if dirty.archetype.variant.0 == 0 {
                let index = usize::from(dirty.archetype.table);
                plans
                    .binary_search_by_key(&index, |(table, _)| *table)
                    .map_or(
                        self.table(pi_ecs_types::entity::TableId(index as u16))
                            .unwrap()
                            .published_rows(),
                        |i| plans[i].1.len,
                    )
            } else {
                let table = usize::from(dirty.archetype.table);
                let variant = usize::from(dirty.archetype.variant);
                member_plans
                    .binary_search_by_key(&(table, variant), |(t, v, _)| (*t, *v))
                    .map_or_else(
                        |_| {
                            self.table(pi_ecs_types::entity::TableId(table as u16))
                                .unwrap()
                                .variants
                                .get(variant)
                                .unwrap()
                                .rows
                                .members
                                .len()
                        },
                        |i| member_plans[i].2.len,
                    )
            };
            let old = column.buffer.contiguous_len();
            let capacity = if len > old {
                len.max(old.saturating_mul(2)).max(32)
            } else {
                old
            };
            let buffer = column.prepare_compacted_buffer(capacity)?;
            compactions.push((dirty, len, buffer));
        }
        // From here on, move rows and install the prepared buffers without allocating.
        for (table_index, plan) in &plans {
            self.tables[*table_index].get_mut().rows.compact_rows(plan);
        }
        for (table, variant, plan) in member_plans {
            let variant = self.tables[table]
                .get_mut()
                .variants
                .get_mut(variant)
                .expect("已计划原型缺失");
            for action in &plan.moves {
                let source = action.source.index() as usize;
                let target = action.target.index() as usize;
                let row = *variant.table_rows.get(source).expect("源表行缺失");
                *variant.table_rows.get_mut(target).expect("目标表行缺失") = row;
            }
            variant.rows.compact_rows(&plan);
        }
        for repair in &result {
            let variant = self.tables[usize::from(repair.archetype.table)]
                .get_mut()
                .variants
                .get_mut(usize::from(repair.archetype.variant))
                .expect("已计划原型缺失");
            *variant
                .table_rows
                .get_mut(repair.archetype_row as usize)
                .expect("成员表行缺失") = repair.table_row;
        }
        for (dirty, len, buffer) in compactions {
            let column = unsafe {
                &mut *self
                    .column_slot(dirty.archetype, dirty.column.0 as usize)
                    .unwrap()
                    .get()
            };
            column.install_compacted_buffer(len, buffer);
        }
        self.dirty_columns.clear(0);
        Ok(result)
    }
    pub(super) fn world_new_inner(
        tables: Box<[Table]>,
        independent: Box<[Option<IndependentStorage>]>,
    ) -> Result<WorldStorage, EcsError> {
        if tables.len() > usize::from(u16::MAX) {
            return Err(error(
                pi_ecs_types::error::ErrorKind::ResourceExhausted,
                "Table 数量超出 16 位编号容量",
            ));
        }
        let dirty_columns = pi_append_vec::AppendVec::default();
        for table in tables.iter() {
            for (index, slot) in table.rows.columns.iter().enumerate() {
                let column = unsafe { &mut *slot.get() };
                let id = super::DirtyColumn {
                    archetype: ArchetypeId {
                        table: table.layout.id(),
                        variant: pi_ecs_types::entity::VariantId(0),
                    },
                    column: crate::table::ColumnId(index as u32),
                };
                if column.buffer.has_segmented_buckets() {
                    dirty_columns.push(id);
                    *column.dirty.get_mut() = true;
                }
            }
        }
        let mut backends = Vec::new();
        let independent_indices = independent
            .into_vec()
            .into_iter()
            .map(|slot| {
                slot.map(|backend| {
                    backends.push(std::cell::UnsafeCell::new(backend));
                    std::num::NonZeroUsize::new(backends.len()).expect("后端下标从一开始")
                })
            })
            .collect();
        Ok(WorldStorage {
            dirty_columns,
            archetype_count: std::sync::atomic::AtomicUsize::new(
                tables.iter().map(|table| table.variants.len()).sum(),
            ),
            tables: tables
                .into_vec()
                .into_iter()
                .map(std::cell::UnsafeCell::new)
                .collect(),
            independent: backends.into(),
            independent_indices,
        })
    }
}

impl WorldStorage {
    pub(super) fn prepare_archetype_inner(
        storage: &WorldStorage,
        id: ArchetypeId,
    ) -> Result<(), EcsError> {
        Self::prepare_archetype_columns(storage, id, Box::new([]), None)
    }

    pub(super) fn prepare_archetype_columns(
        storage: &WorldStorage,
        id: ArchetypeId,
        columns: Box<[crate::column::Column]>,
        layout: Option<ArchetypeLayout>,
    ) -> Result<(), EcsError> {
        if pi_null::Null::is_null(&id.table) || pi_null::Null::is_null(&id.variant) {
            return Err(error(
                pi_ecs_types::error::ErrorKind::InvalidInput,
                "原型不可使用空 Table 或变体编号",
            ));
        }
        let table = storage.table(id.table).ok_or_else(|| {
            error(
                pi_ecs_types::error::ErrorKind::Internal,
                "原型 Table 编号超出已准备存储",
            )
        })?;
        let variant = usize::from(id.variant);
        if variant < table.variants.len() {
            return Ok(());
        }
        if variant != table.variants.len() {
            return Err(error(
                pi_ecs_types::error::ErrorKind::Internal,
                "原型 variant 必须按序追加",
            ));
        }
        let layout = layout.unwrap_or_else(|| {
            ArchetypeLayout::new(
                id,
                table.layout.clone(),
                columns.iter().map(|column| column.component).collect(),
                Box::new([]),
            )
        });
        if layout.table_layout().columns() != table.layout.columns()
            || !layout
                .local_components()
                .iter()
                .copied()
                .eq(columns.iter().map(|column| column.component))
        {
            return Err(error(
                pi_ecs_types::error::ErrorKind::InvalidInput,
                "原型列与布局不一致",
            ));
        }
        let mut columns = columns;
        for column in &mut columns {
            *column.dirty.get_mut() = column.buffer.has_segmented_buckets();
        }
        let entry = Archetype::new(layout, crate::entity_columns::EntityColumns::new(columns));
        assert_eq!(table.variants.push(entry), variant);
        storage
            .archetype_count
            .fetch_add(1, std::sync::atomic::Ordering::Release);
        let entry = table.variants.get(variant).expect("已发布原型缺失");
        for (index, slot) in entry.rows.columns.iter().enumerate() {
            // No row preparation can run during shared publication. The flag was set before append.
            if unsafe { &*slot.get() }
                .dirty
                .load(std::sync::atomic::Ordering::Relaxed)
            {
                storage.dirty_columns.push(super::DirtyColumn {
                    archetype: id,
                    column: crate::table::ColumnId(index as u32),
                });
            }
        }
        Ok(())
    }
}

impl WorldStorage {
    pub(super) fn append_member_inner(
        storage: &mut WorldStorage,
        id: ArchetypeId,
        entity: pi_ecs_types::entity::Entity,
        table_row: TableRow,
    ) -> Result<u32, EcsError> {
        storage
            .table_mut(id.table)
            .ok_or_else(|| error(pi_ecs_types::error::ErrorKind::NotFound, "原型未登记"))?
            .append_member(id.variant, entity, table_row)
    }
}

impl WorldStorage {
    pub(super) fn remove_member_inner(storage: &mut WorldStorage, id: ArchetypeId, row: u32) {
        if let Some(mut table) = storage.table_mut(id.table) {
            table.remove_member(id.variant, row);
        }
    }
}

impl WorldStorage {
    pub(super) fn independent_inner(
        &self,
        component: pi_ecs_types::component::ComponentId,
    ) -> Option<&IndependentStorage> {
        self.independent_slot(component.0 as usize).map(|slot| {
            // SAFETY: 共享存储借用排除安全维护入口；运行内部调用须遵守原授权。
            unsafe { &*slot.get() }
        })
    }
    pub(super) fn table_maintenance_inner(
        &mut self,
        table: pi_ecs_types::entity::TableId,
    ) -> Option<super::TableMaintenance<'_>> {
        self.tables
            .get_mut(usize::from(table))
            .map(|table| super::TableMaintenance {
                table: table.get_mut(),
                dirty_columns: &self.dirty_columns,
            })
    }
}

impl WorldStorage {
    pub(super) fn independent_address_inner(
        &self,
        component: pi_ecs_types::component::ComponentId,
    ) -> Option<std::ptr::NonNull<IndependentStorage>> {
        let slot = self.independent_slot(component.0 as usize)?;
        std::ptr::NonNull::new(slot.get())
    }
    pub(super) fn prepare_independent_inner(
        &mut self,
        component: pi_ecs_types::component::ComponentId,
        entity: pi_ecs_types::entity::Entity,
    ) -> Result<(), EcsError> {
        let slot = self.independent_slot(component.0 as usize).ok_or_else(|| {
            error(
                pi_ecs_types::error::ErrorKind::NotFound,
                "独立存储组件未登记",
            )
        })?;
        // SAFETY: 独占结构操作期无活结果；从固定分配体短借，不替换对象或经 固定句柄 取得独占所有权。
        unsafe { &mut *slot.get() }.prepare(entity)
    }
    pub(super) fn insert_independent_inner(
        &mut self,
        component: pi_ecs_types::component::ComponentId,
        entity: pi_ecs_types::entity::Entity,
        value: crate::ptr::OwningPtr<'_>,
    ) {
        let slot = self
            .independent_slot(component.0 as usize)
            .expect("独立存储组件必须已登记");
        // SAFETY: 独占结构操作且原 insert 前提不变。
        unsafe { &mut *slot.get() }.insert(entity, value)
    }
    pub(super) fn remove_independent_inner(
        &mut self,
        component: pi_ecs_types::component::ComponentId,
        entity: pi_ecs_types::entity::Entity,
    ) -> Option<crate::ptr::OwningPtr<'_>> {
        let slot = self.independent_slot(component.0 as usize)?;
        // SAFETY: 独占结构操作排除相关借用；移出责任绑定本次 self。
        unsafe { &mut *slot.get() }.remove(entity)
    }
    pub(super) unsafe fn insert_independent_raw_inner(
        &mut self,
        component: pi_ecs_types::component::ComponentId,
        entity: pi_ecs_types::entity::Entity,
        source: *mut u8,
        layout: std::alloc::Layout,
    ) {
        let slot = self
            .independent_slot(component.0 as usize)
            .expect("独立存储组件必须已登记");
        // SAFETY: 转发原 raw 安装前提；只短借分配体内部对象。
        unsafe { (&mut *slot.get()).insert_raw(entity, source, layout) }
    }
    pub(super) unsafe fn remove_independent_raw_inner(
        &mut self,
        component: pi_ecs_types::component::ComponentId,
        entity: pi_ecs_types::entity::Entity,
    ) -> Option<*mut u8> {
        let slot = self.independent_slot(component.0 as usize)?;
        // SAFETY: 转发原责任移出前提；长期根指针不由此临时借用派生。
        unsafe { (&mut *slot.get()).remove_raw(entity) }
    }
}

impl WorldStorage {
    pub(super) fn age_change_ticks_inner(
        &mut self,
        now: pi_ecs_types::change_detection::ChangeTick,
    ) {
        fn age(
            rows: &mut crate::entity_columns::EntityColumns,
            now: pi_ecs_types::change_detection::ChangeTick,
        ) {
            for slot in rows.columns.iter() {
                // SAFETY: exclusive maintenance with no live column or tick views.
                let column = unsafe { &mut *slot.get() };
                for ticks in [&mut column.added, &mut column.changed]
                    .into_iter()
                    .flatten()
                {
                    for (_, tick) in ticks.slice_mut(0..rows.members.len()) {
                        if let Some(tick) = tick {
                            now.rebase_expired(tick);
                        }
                    }
                }
            }
        }
        for table in &mut self.tables {
            let table = table.get_mut();
            age(&mut table.rows, now);
            for variant in table.variants.iter_mut() {
                age(&mut variant.rows, now);
            }
        }
        for slot in self.independent.iter() {
            // SAFETY: exclusive maintenance with no live views.
            unsafe { (&mut *slot.get()).age_change_ticks(now) };
        }
    }
}

impl WorldStorage {
    pub(super) fn structural_write_inner(&self) -> super::StructuralStorage<'_> {
        super::StructuralStorage { storage: self }
    }

    pub(super) fn claim_insert_rows_inner(
        &self,
        id: ArchetypeId,
        reused: Option<TableRow>,
    ) -> Result<super::InsertRows<'_>, EcsError> {
        use pi_ecs_types::error::ErrorKind;
        let table = self
            .table(id.table)
            .ok_or_else(|| error(ErrorKind::NotFound, "Table 未登记"))?;
        let variant = table
            .variants
            .get(usize::from(id.variant))
            .ok_or_else(|| error(ErrorKind::NotFound, "原型未登记"))?;
        let row = match reused {
            Some(row) => row,
            None => Table::claim_row_inner(table, Some(&self.dirty_columns))?,
        };
        struct PendingTableRow<'a> {
            table: &'a Table,
            row: Option<TableRow>,
        }
        impl Drop for PendingTableRow<'_> {
            fn drop(&mut self) {
                if let Some(row) = self.row {
                    Table::complete_row_inner(self.table, row, pi_null::Null::null())
                        .expect("准备失败的行必须可撤销");
                }
            }
        }
        let mut pending_table = PendingTableRow {
            table,
            row: reused.is_none().then_some(row),
        };
        let member = variant.rows.claim_row(1 << 20, |member| {
            for (index, slot) in variant.rows.columns.iter().enumerate() {
                let dirty = super::DirtyColumn {
                    archetype: id,
                    column: crate::table::ColumnId(index as u32),
                };
                // SAFETY: the descriptor is frozen and the member slot is uniquely claimed.
                unsafe {
                    crate::column::Column::prepare_inner(
                        &*slot.get(),
                        member,
                        Some((&self.dirty_columns, dirty)),
                    )
                }?;
            }
            let destination = variant.table_rows.load_alloc_ptr(member);
            // SAFETY: no published member refers to this new mapping slot.
            unsafe { destination.write(row) };
            Ok(())
        })?;
        pending_table.row = None;
        Ok(super::InsertRows {
            table,
            variant,
            row,
            owns_table_row: reused.is_none(),
            member: member as u32,
            completed: false,
        })
    }

    pub(super) fn retire_migration_rows_inner(
        &self,
        source: ArchetypeId,
        member: u32,
        row: Option<TableRow>,
    ) {
        let table = self.table(source.table).expect("源 Table 缺失");
        let variant = table
            .variants
            .get(usize::from(source.variant))
            .expect("源原型缺失");
        variant.rows.retire(member);
        if let Some(row) = row {
            table.rows.retire(row.index());
        }
    }
}

impl super::InsertRows<'_> {
    fn column_and_index(
        &self,
        local: bool,
        column: crate::table::ColumnId,
    ) -> Option<(&crate::column::Column, usize)> {
        let (columns, row) = if local {
            (&self.variant.rows.columns, self.member as usize)
        } else {
            (&self.table.rows.columns, self.row.index() as usize)
        };
        let slot = columns.get(column.0 as usize)?;
        // SAFETY: append-only authority keeps the descriptor stable.
        Some((unsafe { &*slot.get() }, row))
    }

    pub(super) fn slot_inner(
        &self,
        local: bool,
        column: crate::table::ColumnId,
    ) -> Option<std::ptr::NonNull<u8>> {
        let (column, row) = self.column_and_index(local, column)?;
        column.prepared_slot(row)
    }

    pub(super) unsafe fn set_ticks_inner(
        &mut self,
        local: bool,
        column: crate::table::ColumnId,
        ticks: pi_ecs_types::change_detection::ComponentTicks,
    ) {
        let (column, row) = self.column_and_index(local, column).expect("认领列缺失");
        for (array, tick) in [
            (column.added.as_ref(), ticks.added),
            (column.changed.as_ref(), ticks.changed),
        ] {
            if let (Some(array), Some(tick)) = (array, tick) {
                // SAFETY: only this token can initialize tick slots of the new row.
                *unsafe { array.load(row) }.expect("认领 tick 缺失") = Some(tick);
            }
        }
    }

    pub(super) fn publish_inner(mut self, entity: pi_ecs_types::entity::Entity) {
        assert!(!pi_null::Null::is_null(&entity));
        self.completed = true;
        self.variant
            .rows
            .complete_row(self.member as usize, entity)
            .expect("原型行发布失败");
        if self.owns_table_row {
            Table::complete_row_inner(self.table, self.row, entity).expect("Table 行发布失败");
        }
    }

    pub(super) fn drop_inner(&mut self) {
        if !self.completed {
            self.variant
                .rows
                .complete_row(self.member as usize, pi_null::Null::null())
                .expect("原型行撤销失败");
            if self.owns_table_row {
                Table::complete_row_inner(self.table, self.row, pi_null::Null::null())
                    .expect("Table 行撤销失败");
            }
        }
    }
}

impl super::StructuralStorage<'_> {
    pub(super) fn table_mut_inner(
        &mut self,
        table: pi_ecs_types::entity::TableId,
    ) -> Option<super::TableMaintenance<'_>> {
        let slot = self.storage.tables.get(usize::from(table))?;
        // SAFETY: the structural capability excludes views of this table.
        let table = unsafe { &mut *slot.get() };
        Some(super::TableMaintenance {
            table,
            dirty_columns: &self.storage.dirty_columns,
        })
    }

    pub(super) fn independent_mut_inner(
        &mut self,
        component: pi_ecs_types::component::ComponentId,
    ) -> Option<&mut IndependentStorage> {
        let slot = self.storage.independent_slot(component.0 as usize)?;
        // SAFETY: the structural capability excludes views of this backend.
        Some(unsafe { &mut *slot.get() })
    }
}

impl super::TableMaintenance<'_> {
    pub(super) fn variant_column_mut_inner(
        &mut self,
        variant: pi_ecs_types::entity::VariantId,
        column: crate::table::ColumnId,
    ) -> Option<crate::column::ColumnMaintenance<'_>> {
        WorldStorage::variant_column_maintenance(self.table, self.dirty_columns, variant, column)
    }

    pub(super) fn prepare_variant_row_inner(
        &mut self,
        variant: pi_ecs_types::entity::VariantId,
        row: usize,
    ) -> Result<(), EcsError> {
        let len = self
            .table
            .variants
            .get(usize::from(variant))
            .expect("原型未登记")
            .rows
            .columns
            .len();
        for index in 0..len {
            self.variant_column_mut_inner(variant, crate::table::ColumnId(index as u32))
                .unwrap()
                .prepare(row)?;
        }
        Ok(())
    }

    pub(super) fn append_member_inner(
        &mut self,
        variant: pi_ecs_types::entity::VariantId,
        entity: pi_ecs_types::entity::Entity,
        table_row: TableRow,
    ) -> Result<u32, EcsError> {
        let variant = self
            .table
            .variants
            .get_mut(usize::from(variant))
            .ok_or_else(|| error(pi_ecs_types::error::ErrorKind::NotFound, "原型未登记"))?;
        let row = variant.rows.members.len();
        if row >= 1 << 20 {
            return Err(error(
                pi_ecs_types::error::ErrorKind::ResourceExhausted,
                "原型成员行超出 20 位容量",
            ));
        }
        *variant.table_rows.alloc(row) = table_row;
        variant.rows.push_member(entity);
        Ok(row as u32)
    }

    pub(super) fn remove_member_inner(
        &mut self,
        variant: pi_ecs_types::entity::VariantId,
        row: u32,
    ) {
        if let Some(variant) = self.table.variants.get_mut(usize::from(variant)) {
            variant.rows.retire(row);
        }
    }
}

impl WorldStorage {
    pub(super) fn variant_column_maintenance<'a>(
        table: &'a mut Table,
        queue: &'a pi_append_vec::AppendVec<super::DirtyColumn>,
        variant: pi_ecs_types::entity::VariantId,
        column: crate::table::ColumnId,
    ) -> Option<crate::column::ColumnMaintenance<'a>> {
        let archetype = ArchetypeId {
            table: table.layout.id(),
            variant,
        };
        let slot = table
            .variants
            .get_mut(usize::from(variant))?
            .rows
            .columns
            .get(column.0 as usize)?;
        Some(crate::column::ColumnMaintenance {
            slot,
            registration: Some((queue, super::DirtyColumn { archetype, column })),
        })
    }
}

impl WorldStorage {
    pub(super) unsafe fn detach_independent_slot_storage_inner(
        &self,
        component: pi_ecs_types::component::ComponentId,
        entity: pi_ecs_types::entity::Entity,
    ) -> Option<(
        std::ptr::NonNull<u8>,
        pi_ecs_types::change_detection::ComponentTicks,
    )> {
        let backend = self.independent_address(component)?;
        unsafe { backend.as_ref().detach_slot(entity) }
    }

    pub(super) unsafe fn claim_independent_insert_storage_inner(
        &self,
        component: pi_ecs_types::component::ComponentId,
        entity: pi_ecs_types::entity::Entity,
    ) -> Result<crate::independent_storage::IndependentInsertSlot<'_>, pi_ecs_types::error::EcsError>
    {
        let backend = self.independent_address(component).expect("独立后端缺失");
        unsafe { backend.as_ref().claim_insert(entity) }
    }

    pub(super) fn tables_storage_inner(&self) -> impl Iterator<Item = &Table> {
        self.tables.iter().map(|slot| unsafe { &*slot.get() })
    }

    fn independent_slot(&self, index: usize) -> Option<&std::cell::UnsafeCell<IndependentStorage>> {
        let slot = self.independent_indices.get(index)?.as_ref()?.get() - 1;
        self.independent.get(slot)
    }

    pub(super) fn column_slot_storage_inner(
        &self,
        id: pi_ecs_types::entity::ArchetypeId,
        column: usize,
    ) -> Option<&std::cell::UnsafeCell<Column>> {
        if id.variant.0 == 0 {
            self.table(id.table)?.rows.columns.get(column)
        } else {
            self.table(id.table)?
                .variants
                .get(usize::from(id.variant))?
                .rows
                .columns
                .get(column)
        }
    }

    pub(super) fn archetype_storage_inner(
        &self,
        id: pi_ecs_types::entity::ArchetypeId,
    ) -> Option<&crate::archetype::Archetype> {
        self.table(id.table)?.variants.get(usize::from(id.variant))
    }

    pub(super) fn variant_count_storage_inner(
        &self,
        table: pi_ecs_types::entity::TableId,
    ) -> usize {
        self.table(table).map_or(0, |table| table.variants.len())
    }

    pub(super) fn archetype_column_address_storage_inner(
        &self,
        id: pi_ecs_types::entity::ArchetypeId,
        column: crate::table::ColumnId,
    ) -> Option<std::ptr::NonNull<Column>> {
        let slot = self
            .table(id.table)?
            .variants
            .get(usize::from(id.variant))?
            .rows
            .columns
            .get(column.0 as usize)?;
        std::ptr::NonNull::new(slot.get())
    }

    pub(super) fn archetype_column_mut_storage_inner(
        &mut self,
        id: pi_ecs_types::entity::ArchetypeId,
        column: crate::table::ColumnId,
    ) -> Option<crate::column::ColumnMaintenance<'_>> {
        let table = self.tables.get_mut(usize::from(id.table))?.get_mut();
        Self::variant_column_maintenance(table, &self.dirty_columns, id.variant, column)
    }

    pub(super) fn prepare_archetype_row_storage_inner(
        &mut self,
        id: pi_ecs_types::entity::ArchetypeId,
        row: usize,
    ) -> Result<(), pi_ecs_types::error::EcsError> {
        self.table_mut(id.table)
            .expect("原型未登记")
            .prepare_variant_row(id.variant, row)
    }
}

impl super::TableMaintenance<'_> {
    pub(super) fn column_mut_storage_inner(
        &mut self,
        column: crate::table::ColumnId,
    ) -> Option<crate::column::ColumnMaintenance<'_>> {
        let archetype = pi_ecs_types::entity::ArchetypeId {
            table: self.table.layout.id(),
            variant: pi_ecs_types::entity::VariantId(0),
        };
        let mut maintenance = self.table.column_mut(column)?;
        maintenance.registration = Some((self.dirty_columns, DirtyColumn { archetype, column }));
        Some(maintenance)
    }
}
