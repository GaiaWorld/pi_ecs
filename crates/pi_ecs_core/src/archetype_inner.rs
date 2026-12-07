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
