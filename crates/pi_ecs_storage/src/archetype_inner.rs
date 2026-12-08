//! 原型构造与布局查询。
use super::{Archetype, ArchetypeLayout, ComponentStorage, EntityColumns, TableLayout};
use crate::table::ColumnId;
use pi_ecs_types::{component::ComponentId, entity::ArchetypeId};

impl Archetype {
    pub(super) fn new_inner(layout: ArchetypeLayout, rows: EntityColumns) -> Self {
        Self {
            layout,
            rows,
            table_rows: pi_arr::Arr::new(),
        }
    }
}

impl ArchetypeLayout {
    pub(super) fn new_inner(
        id: ArchetypeId,
        table_layout: TableLayout,
        local_components: Box<[ComponentId]>,
        independent_components: Box<[ComponentId]>,
    ) -> Self {
        assert_eq!(id.table, table_layout.id());
        assert!(local_components.windows(2).all(|pair| pair[0] < pair[1]));
        assert!(independent_components
            .windows(2)
            .all(|pair| pair[0] < pair[1]));
        assert!(local_components.iter().all(|id| table_layout
            .columns()
            .binary_search(id)
            .is_err()
            && independent_components.binary_search(id).is_err()));
        assert!(independent_components
            .iter()
            .all(|id| table_layout.columns().binary_search(id).is_err()));
        assert!(
            id.variant.0 != 0 || (local_components.is_empty() && independent_components.is_empty())
        );
        Self {
            id,
            table_layout,
            local_components: local_components.into(),
            independent_components: independent_components.into(),
        }
    }

    pub(super) fn with_variant_inner(mut self, variant: pi_ecs_types::entity::VariantId) -> Self {
        assert!(variant.0 != 0);
        self.id.variant = variant;
        self
    }

    pub(super) fn column_storage_of_inner(&self, id: ComponentId) -> Option<ComponentStorage> {
        self.table_layout
            .columns()
            .binary_search(&id)
            .ok()
            .map(|i| ComponentStorage::TableColumn(ColumnId(i as u32)))
            .or_else(|| {
                self.local_components
                    .binary_search(&id)
                    .ok()
                    .map(|i| ComponentStorage::LocalColumn(ColumnId(i as u32)))
            })
    }

    pub(super) fn storage_of_inner(&self, id: ComponentId) -> Option<ComponentStorage> {
        self.column_storage_of_inner(id).or_else(|| {
            self.independent_components
                .binary_search(&id)
                .ok()
                .map(|_| ComponentStorage::Independent)
        })
    }

    pub(super) fn contains_inner(&self, id: ComponentId) -> bool {
        self.storage_of_inner(id).is_some()
    }

    pub(super) fn components_inner(
        &self,
    ) -> impl Iterator<Item = (ComponentId, ComponentStorage)> + Clone + '_ {
        let groups = [
            self.table_layout.columns(),
            &self.local_components,
            &self.independent_components,
        ];
        let mut positions = [0; 3];
        std::iter::from_fn(move || {
            let (group, id) = groups
                .iter()
                .enumerate()
                .filter_map(|(group, ids)| ids.get(positions[group]).map(|&id| (group, id)))
                .min_by_key(|&(_, id)| id)?;
            let column = ColumnId(positions[group] as u32);
            positions[group] += 1;
            Some((
                id,
                match group {
                    0 => ComponentStorage::TableColumn(column),
                    1 => ComponentStorage::LocalColumn(column),
                    _ => ComponentStorage::Independent,
                },
            ))
        })
    }

    pub(super) fn component_ids_inner(&self) -> impl Iterator<Item = ComponentId> + Clone + '_ {
        self.components_inner().map(|(id, _)| id)
    }
}
