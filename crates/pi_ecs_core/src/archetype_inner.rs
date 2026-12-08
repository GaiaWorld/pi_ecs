//! 原型只读声明访问的配对芯。
#[cfg(test)]
mod tests {
    use crate::{
        component::{Component, PlainAccess, StoragePolicy},
        world::World,
    };
    struct Value;
    impl Component for Value {
        type Access = PlainAccess;
    }

    #[test]
    fn published_layout_keeps_independent_ids_and_column_indices_separate() {
        use crate::archetype::ComponentStorage::*;
        use pi_ecs_storage::table::ColumnId;
        struct Local;
        struct IndependentValue;
        impl Component for Local {
            type Access = PlainAccess;
        }
        impl Component for IndependentValue {
            type Access = PlainAccess;
        }
        let mut world = World::new().unwrap();
        let local = world
            .register_component::<Local>(StoragePolicy::TableEligible)
            .unwrap();
        let independent = world
            .register_component::<IndependentValue>(StoragePolicy::IndependentOnly)
            .unwrap();
        let shared = world
            .register_component::<Value>(StoragePolicy::TableEligible)
            .unwrap();
        let base = world.register_table(&[shared]).unwrap();
        world.finish_registration().unwrap();
        let id = world
            .register_archetype(&[shared, local, independent])
            .unwrap();
        let layout = world.archetype(id).unwrap().layout().clone();
        assert_eq!(layout.table_id(), base.table);
        assert_eq!(layout.local_components(), &[local]);
        assert_eq!(layout.independent_components(), &[independent]);
        assert_eq!(
            layout.components().collect::<Vec<_>>(),
            vec![
                (local, LocalColumn(ColumnId(0))),
                (independent, Independent),
                (shared, TableColumn(ColumnId(0))),
            ]
        );
        assert_eq!(layout.column_storage_of(independent), None);
        assert_eq!(layout.storage_of(independent), Some(Independent));
        world.close().unwrap();
        assert!(layout.contains(shared));
    }
    // Seam: World 真实登记后公开原型元数据读取，不构造伪原型。
    #[test]
    fn rc_archetype_registered_metadata_identity() {
        let mut world = World::new().unwrap();
        let value = world
            .register_component::<Value>(StoragePolicy::TableEligible)
            .unwrap();
        let id = world.register_table(&[value]).unwrap();
        world.finish_registration().unwrap();
        let archetype = world.storage.as_ref().unwrap().archetype(id).unwrap();
        assert_eq!(archetype.id(), id);
        assert_eq!(archetype.table_id(), id.table);
        assert_eq!(archetype.layout().component_ids().count(), 1);
        assert_eq!(archetype.layout().component_ids().next(), Some(value));
        assert_eq!(
            archetype.layout().storage_of(value).unwrap(),
            crate::archetype::ComponentStorage::TableColumn(pi_ecs_storage::table::ColumnId(0))
        );
        world.close().unwrap();
    }
}

use super::{Archetype, ArchetypeIter, WorldStorage};
use pi_ecs_types::entity::{ArchetypeId, TableId, VariantId};

impl<'a> ArchetypeIter<'a> {
    pub(super) fn new_inner(storage: &'a WorldStorage) -> Self {
        let ends: std::sync::Arc<[_]> = (0..storage.table_count())
            .map(|table| storage.variant_count(TableId(table as u16)))
            .collect();
        let remaining = ends.iter().sum();
        Self {
            storage,
            ends,
            table: 0,
            variant: 0,
            remaining,
        }
    }

    pub(super) fn get_inner(&self, mut offset: usize) -> Option<&'a Archetype> {
        for table in self.table..self.ends.len() {
            let start = if table == self.table { self.variant } else { 0 };
            if offset < self.ends[table] - start {
                return self.find_inner(ArchetypeId {
                    table: TableId(table as u16),
                    variant: VariantId((start + offset) as u16),
                });
            }
            offset -= self.ends[table] - start;
        }
        None
    }

    pub(super) fn find_inner(&self, id: ArchetypeId) -> Option<&'a Archetype> {
        (usize::from(id.variant) < *self.ends.get(usize::from(id.table))?)
            .then(|| self.storage.archetype(id))
            .flatten()
    }

    pub(super) fn iter_inner(&self) -> Self {
        self.clone()
    }

    pub(super) fn next_inner(&mut self) -> Option<&'a Archetype> {
        while self.table < self.ends.len() && self.variant == self.ends[self.table] {
            self.table += 1;
            self.variant = 0;
        }
        if self.remaining == 0 {
            return None;
        }
        let id = ArchetypeId {
            table: TableId(self.table as u16),
            variant: VariantId(self.variant as u16),
        };
        self.variant += 1;
        self.remaining -= 1;
        Some(self.storage.archetype(id).expect("已发布原型缺失"))
    }
}
