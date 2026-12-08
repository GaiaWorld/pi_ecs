//! Table 布局配对芯；只构造空物理布局与 Table。
#[cfg(test)]
mod capacity_tests {
    use crate::table::{Table, TableLayout};
    #[test]
    fn claimed_column_slot_is_writable_before_row_publication() {
        use crate::{column::Column, table::ColumnId};
        use pi_ecs_types::{
            component::ComponentId,
            entity::{Entity, KeyData},
        };
        use std::{alloc::Layout, mem::MaybeUninit};
        let component = ComponentId(0);
        let layout =
            TableLayout::new(pi_ecs_types::entity::TableId(0), Box::new([component])).unwrap();
        let column = Column::new(component, Layout::new::<u64>()).unwrap();
        let mut table = Table::new(&layout, Box::new([column])).unwrap();
        let row = table.claim_row().unwrap();
        let column = ColumnId(0);
        let target = table.claimed_column_slot(row, column).unwrap();
        // SAFETY: the buffer was prepared for u64 and is not accessed elsewhere.
        unsafe {
            target.cast::<MaybeUninit<u64>>().as_mut().write(317);
        }
        let entity = Entity::from(KeyData::new(0, 1));
        table.publish_row(row, entity).unwrap();
        assert!(table.claimed_column_slot(row, column).is_none());
        // SAFETY: the row is published and its only column was initialized above.
        let mut storage_column = table.column_mut(column).unwrap();
        let pointer = unsafe { storage_column.get(row.index() as usize) };
        assert_eq!(
            unsafe { *pointer.as_non_null().cast::<u64>().as_ref() },
            317
        );
    }

    #[test]
    fn multiple_claims_do_not_advance_the_published_length() {
        let layout = TableLayout::new(pi_ecs_types::entity::TableId(0), Box::new([])).unwrap();
        let mut table = Table::new(&layout, Box::new([])).unwrap();
        table.claim_row().unwrap();
        assert_eq!(table.claim_row().unwrap().index(), 1);
        assert_eq!(table.published_rows(), 0);
    }
}

use crate::table::{Table, TableLayout};
use pi_ecs_types::{
    component::ComponentId,
    entity::{ArchetypeId, Entity},
    error::EcsError,
};
impl Table {
    pub(super) fn entities_from_inner(
        &self,
        row: usize,
    ) -> impl Iterator<Item = Option<Entity>> + '_ {
        self.rows
            .members
            .slice(row..self.published_rows())
            .map(crate::entity_columns::EntityColumns::decode_member)
    }

    pub(super) fn new_inner(
        layout: &TableLayout,
        columns: Box<[crate::column::Column]>,
    ) -> Result<Table, EcsError> {
        if columns.len() != layout.columns.len() {
            return Err(pi_ecs_types::error::classified_error(
                pi_ecs_types::error::ErrorKind::InvalidInput,
                "Table 列数量与布局不一致",
            ));
        }
        for (column, component) in columns.iter().zip(layout.columns.iter()) {
            if column.component != *component {
                return Err(pi_ecs_types::error::classified_error(
                    pi_ecs_types::error::ErrorKind::InvalidInput,
                    "Table 列组件与布局顺序不一致",
                ));
            }
        }
        let variants = pi_append_vec::AppendVec::default();
        let base_id = ArchetypeId {
            table: layout.id,
            variant: pi_ecs_types::entity::VariantId(0),
        };
        let base = crate::archetype::ArchetypeLayout::new(
            base_id,
            layout.clone(),
            Box::new([]),
            Box::new([]),
        );
        variants.push(crate::archetype::Archetype::new(
            base,
            crate::entity_columns::EntityColumns::new(Box::new([])),
        ));
        Ok(Table {
            layout: layout.clone(),
            rows: crate::entity_columns::EntityColumns::new(columns),
            variants,
        })
    }
}
impl TableLayout {
    pub(super) fn layout_new_inner(
        id: pi_ecs_types::entity::TableId,
        columns: Box<[ComponentId]>,
    ) -> Result<TableLayout, EcsError> {
        if pi_null::Null::is_null(&id) {
            return Err(pi_ecs_types::error::classified_error(
                pi_ecs_types::error::ErrorKind::InvalidInput,
                "TableLayout 不能使用空 Table 编号",
            ));
        }
        if !columns.windows(2).all(|pair| pair[0] < pair[1]) {
            return Err(pi_ecs_types::error::classified_error(
                pi_ecs_types::error::ErrorKind::InvalidInput,
                "TableLayout 列必须升序且无重复",
            ));
        }
        Ok(TableLayout {
            id,
            columns: columns.into(),
        })
    }
}
impl TableLayout {
    pub(super) fn layout_id_inner(layout: &TableLayout) -> pi_ecs_types::entity::TableId {
        layout.id
    }
}
impl TableLayout {
    pub(super) fn layout_columns_inner(layout: &TableLayout) -> &[ComponentId] {
        &layout.columns
    }
}

impl Table {
    /// Returns a raw, untyped destination in a claimed, unpublished row.
    /// The address is invalidated by table maintenance. It must only be written
    /// by the unique initializer and never read before initialization.
    pub fn claimed_column_slot(
        &mut self,
        row: crate::table::TableRow,
        column: crate::table::ColumnId,
    ) -> Option<std::ptr::NonNull<u8>> {
        if !(self.published_rows()..self.published_rows() + self.pending_rows())
            .contains(&(row.index() as usize))
        {
            return None;
        }
        let column = self.rows.columns.get(column.0 as usize)?;
        // SAFETY: the exclusive Table borrow excludes column maintenance and
        // live views. Only a raw destination address is returned.
        let column = unsafe { &*column.get() };
        std::ptr::NonNull::new(column.buffer.get(row.index() as usize)?)
    }

    pub(crate) fn claim_row_inner(
        table: &Table,
        queue: Option<&pi_append_vec::AppendVec<crate::storage::DirtyColumn>>,
    ) -> Result<crate::table::TableRow, EcsError> {
        let row = table.rows.claim_row(u32::MAX as usize, |row| {
            let id = ArchetypeId {
                table: table.layout.id(),
                variant: pi_ecs_types::entity::VariantId(0),
            };
            for (index, slot) in table.rows.columns.iter().enumerate() {
                let registration = queue.map(|queue| {
                    (
                        queue,
                        crate::storage::DirtyColumn {
                            archetype: id,
                            column: crate::table::ColumnId(index as u32),
                        },
                    )
                });
                // SAFETY: column layout is stable, and growth does not reborrow live slots.
                unsafe { crate::column::Column::prepare_inner(&*slot.get(), row, registration) }?;
            }
            Ok(())
        })?;
        Ok(crate::table::TableRow::new(row as u32))
    }

    pub(super) fn publish_row_inner(
        table: &mut Table,
        row: crate::table::TableRow,
        entity: pi_ecs_types::entity::Entity,
    ) -> Result<(), EcsError> {
        if row.index() as usize != table.published_rows() || pi_null::Null::is_null(&entity) {
            return Err(pi_ecs_types::error::classified_error(
                pi_ecs_types::error::ErrorKind::InvalidInput,
                "Table 发布要求已准备的尾行与有效 Entity",
            ));
        }
        Self::complete_row_inner(table, row, entity)
    }

    pub(crate) fn complete_row_inner(
        table: &Table,
        row: crate::table::TableRow,
        entity: pi_ecs_types::entity::Entity,
    ) -> Result<(), EcsError> {
        table.rows.complete_row(row.index() as usize, entity)
    }

    pub(super) fn retire_row_inner(table: &mut Table, row: crate::table::TableRow) {
        table.rows.retire(row.index());
    }
}

#[cfg(all(test, not(target_family = "wasm")))]
#[test]
fn completed_table_rows_publish_only_the_contiguous_prefix() {
    use pi_ecs_types::entity::{Entity, KeyData, TableId};
    let layout = TableLayout::new(TableId(0), Box::new([])).unwrap();
    let mut table = Table::new(&layout, Box::new([])).unwrap();
    let first = Table::claim_row_inner(&table, None).unwrap();
    let second = Table::claim_row_inner(&table, None).unwrap();
    let a = Entity::from(KeyData::new(0, 1));
    let b = Entity::from(KeyData::new(1, 1));
    std::thread::scope(|scope| {
        let table = &table;
        scope
            .spawn(move || Table::complete_row_inner(table, second, b).unwrap())
            .join()
            .unwrap();
        assert_eq!(table.published_rows(), 0);
        scope
            .spawn(move || Table::complete_row_inner(table, first, a).unwrap())
            .join()
            .unwrap();
    });
    assert_eq!(
        table.entities_from(0).collect::<Vec<_>>(),
        [Some(a), Some(b)]
    );
    assert_eq!(table.pending_rows(), 0);
}

impl Table {
    pub(super) fn column_maintenance_inner(
        &mut self,
        column: crate::table::ColumnId,
    ) -> Option<crate::column::ColumnMaintenance<'_>> {
        self.rows
            .columns
            .get(column.0 as usize)
            .map(|slot| crate::column::ColumnMaintenance {
                slot,
                registration: None,
            })
    }
}

impl Table {
    pub(super) fn column_address_inner(
        &self,
        column: crate::table::ColumnId,
    ) -> Option<std::ptr::NonNull<crate::column::Column>> {
        let slot = self.rows.columns.get(column.0 as usize)?;
        std::ptr::NonNull::new(slot.get())
    }
}
