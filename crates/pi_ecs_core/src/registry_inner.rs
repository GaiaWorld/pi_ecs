//! 登记配对芯；负责类型/Table/基础原型的元数据冻结。

use pi_ecs_types::entity::{TableId, VariantId};

#[cfg(test)]
mod registry_tests {
    use super::*;
    use crate::component::{Component, PlainAccess};

    #[repr(align(64))]
    struct Aligned([u8; 65]);
    impl Component for Aligned {
        type Access = PlainAccess;
    }

    #[cfg(not(target_family = "wasm"))]
    #[test]
    fn concurrent_archetype_publication_rechecks_previews_and_preserves_readers() {
        use crate::component::StoragePolicy::IndependentOnly;
        use crate::world::World;
        use std::sync::Barrier;

        let mut world = World::new().unwrap();
        let a = world
            .register_component::<Aligned>(IndependentOnly)
            .unwrap();
        let b = world
            .register_component::<External>(IndependentOnly)
            .unwrap();
        world.finish_registration().unwrap();
        let registry = &world.registry;
        let storage = world.storage.as_ref().unwrap();
        let before = crate::archetype::ArchetypeIter::new(storage);
        let base = before.get(0).unwrap();
        let first = registry.plan_archetype(storage, &[a]).unwrap();
        let duplicate = registry.plan_archetype(storage, &[a]).unwrap();
        let other = registry.plan_archetype(storage, &[b]).unwrap();
        assert_eq!(first.id, other.id);

        let start = Barrier::new(3);
        let publish = |plan| {
            start.wait();
            let id = registry.publish_archetype(storage, plan).unwrap();
            assert_eq!(storage.member_len(id).unwrap(), 0);
            assert_eq!(storage.archetype(id).unwrap().id(), id);
            id
        };
        let (a_id, duplicate_id, b_id) = std::thread::scope(|scope| {
            let a = scope.spawn(|| publish(first));
            let duplicate = scope.spawn(|| publish(duplicate));
            let b = scope.spawn(|| publish(other));
            (
                a.join().unwrap(),
                duplicate.join().unwrap(),
                b.join().unwrap(),
            )
        });
        assert_eq!(a_id, duplicate_id);
        assert_ne!(a_id, b_id);
        assert_eq!(registry.find_archetype_id(a_id.table, &[a]), Some(a_id));
        assert_eq!(registry.find_archetype_id(b_id.table, &[b]), Some(b_id));
        assert_eq!(before.count(), 1);
        assert_eq!(crate::archetype::ArchetypeIter::new(storage).len(), 3);
        assert!(std::ptr::eq(
            base,
            crate::archetype::ArchetypeIter::new(storage)
                .get(0)
                .unwrap()
        ));
        world.close().unwrap();
    }

    struct External;
    struct ExternalAccess;
    impl Component for External {
        type Access = ExternalAccess;
    }
    // SAFETY: 本测试策略只读单槽，不开放写权限；release 唯一清偿普通 ZST。
    unsafe impl crate::component::ComponentPolicy<External> for ExternalAccess {
        type Read<'a, 'w> = &'a External;
        type Write<'a, 'w> = ();

        unsafe fn read<'a, 'w>(
            value: &'a External,
            _world: crate::unsafe_world_cell::UnsafeWorldCell<'w>,
        ) -> Self::Read<'a, 'w> {
            value
        }
        unsafe fn write<'a, 'w>(
            _value: &'a mut External,
            _world: crate::unsafe_world_cell::UnsafeWorldCell<'w>,
            _marker: crate::change_detection::ChangeMarker<'a>,
        ) -> Self::Write<'a, 'w> {
        }
        unsafe fn read_removed<'a>(
            value: &'a External,
            _world: crate::unsafe_world_cell::UnsafeWorldCell<'a>,
        ) -> Self::Read<'a, 'a> {
            value
        }
        unsafe fn release(
            value: &mut std::mem::ManuallyDrop<External>,
            _world: crate::unsafe_world_cell::UnsafeWorldCell<'_>,
            _mode: crate::component_policy::ReleaseMode,
        ) {
            unsafe { std::mem::ManuallyDrop::drop(value) };
        }
    }

    #[test]
    fn registry_accepts_external_policy_and_interleaves_stable_ids_with_zst() {
        let mut registry = TypeRegistry::new();
        let external = registry
            .register_component::<External>(StoragePolicy::IndependentOnly)
            .unwrap();
        let plain = registry
            .register_component::<Aligned>(StoragePolicy::TableEligible)
            .unwrap();
        assert_eq!(external, ComponentId(0));
        assert_eq!(plain, ComponentId(1));
        let info = registry.component(external).unwrap();
        assert_eq!(info.type_id, TypeId::of::<External>());
        assert_eq!(info.layout.size(), 0);
        assert_eq!(info.layout.align(), 1);
        assert_eq!(info.storage, StoragePolicy::IndependentOnly);
        // 仅验证登记的擦除入口身份，不能代替真实 World 下的释放调用验收。
        let expected: crate::component::ComponentRelease = release_component::<External>;
        assert!(std::ptr::fn_addr_eq(info.release, expected));
    }

    #[test]
    fn registry_repeat_and_conflict_preserve_original_metadata() {
        let mut registry = TypeRegistry::new();
        let id = registry
            .register_component::<Aligned>(StoragePolicy::TableEligible)
            .unwrap();
        registry.components[id.0 as usize].tracking.changed_notice = true;
        let release = registry.component(id).unwrap().release;
        assert_eq!(
            registry
                .register_component::<Aligned>(StoragePolicy::TableEligible)
                .unwrap(),
            id
        );
        assert!(
            registry
                .register_component::<Aligned>(StoragePolicy::IndependentOnly)
                .is_err()
        );
        let info = registry.component(id).unwrap();
        assert_eq!(info.storage, StoragePolicy::TableEligible);
        assert!(info.tracking.changed_notice);
        assert!(std::ptr::fn_addr_eq(info.release, release));
        assert_eq!(registry.components.len(), 1);
        assert_eq!(registry.component_ids.len(), 1);
        assert_eq!(
            registry.component_ids.get(&TypeId::of::<Aligned>()),
            Some(&id)
        );
        assert_eq!(
            registry
                .register_component::<External>(StoragePolicy::IndependentOnly)
                .unwrap(),
            ComponentId(1)
        );
    }

    #[test]
    fn registry_freeze_allows_repeat_but_rejects_new_type_and_conflict() {
        let mut registry = TypeRegistry::new();
        let id = registry
            .register_component::<External>(StoragePolicy::IndependentOnly)
            .unwrap();
        registry.freeze(1).unwrap();
        assert_eq!(
            registry
                .register_component::<External>(StoragePolicy::IndependentOnly)
                .unwrap(),
            id
        );
        assert!(
            registry
                .register_component::<External>(StoragePolicy::TableEligible)
                .is_err()
        );
        assert!(
            registry
                .register_component::<Aligned>(StoragePolicy::TableEligible)
                .is_err()
        );
        assert_eq!(registry.components.len(), 1);
        assert_eq!(registry.component_ids.len(), 1);
        assert!(
            !registry
                .component_ids
                .contains_key(&TypeId::of::<Aligned>())
        );
        let info = registry.component(id).unwrap();
        assert_eq!(info.type_id, TypeId::of::<External>());
        assert_eq!(info.storage, StoragePolicy::IndependentOnly);
        assert_eq!(info.layout.size(), 0);
    }

    // Seam: TypeRegistry::register_component / component；不构造 World 或组件值。
    #[test]
    fn registry_publishes_real_type_layout_and_initial_tracking() {
        let mut registry = TypeRegistry::new();
        let id = registry
            .register_component::<Aligned>(StoragePolicy::TableEligible)
            .unwrap();
        assert_eq!(id, ComponentId(0));
        let info = registry.component(id).unwrap();
        assert_eq!(info.id, id);
        assert_eq!(info.type_id, TypeId::of::<Aligned>());
        assert_eq!(info.name, std::any::type_name::<Aligned>());
        assert_eq!(info.layout.size(), 128);
        assert_eq!(info.layout.align(), 64);
        assert_eq!(info.storage, StoragePolicy::TableEligible);
        let demand = info.tracking;
        assert!(!demand.added_tick && !demand.changed_tick);
        assert!(!demand.added_notice && !demand.changed_notice && !demand.removed_notice);
    }
}
use crate::{
    archetype::ArchetypeLayout,
    component::{ComponentId, ComponentInfo, StoragePolicy},
    registry::TypeRegistry,
};
use pi_ecs_storage::table::TableLayout;
use pi_ecs_types::{entity::ArchetypeId, error::EcsError};
use std::{alloc::Layout, any::TypeId, collections::HashMap};

// SAFETY: 登记绑定真实 T；调用者提供同类型、已撤销且唯一的值责任及同源清理上下文。
// 只将该责任转给 T::Access，不追加普通析构；底层分配仍归来源所有。
unsafe fn release_component<T: crate::component::Component>(
    context: &crate::destruction::ReleaseContext<'_>,
    value: pi_ecs_storage::ptr::OwningPtr<'_>,
) {
    let value = unsafe { &mut *value.into_raw().cast::<std::mem::ManuallyDrop<T>>() };
    unsafe {
        <T::Access as crate::component::ComponentPolicy<T>>::release(
            value,
            context.world,
            context.mode,
        );
    }
}

fn error(kind: pi_ecs_types::error::ErrorKind, message: &str) -> EcsError {
    pi_ecs_types::error::classified_error(kind, message)
}

impl TypeRegistry {
    pub(crate) fn new_inner() -> TypeRegistry {
        let empty_id = TableId(0);
        let empty = TableLayout::new(empty_id, Box::new([])).expect("empty table layout is valid");
        let mut table_ids = HashMap::new();
        table_ids.insert(Box::<[ComponentId]>::from([]), empty_id);
        TypeRegistry {
            components: Vec::new(),
            component_ids: HashMap::new(),
            tables: vec![empty],
            table_ids,
            ids_by_table: Vec::new(),
            frozen: false,
        }
    }
}

impl TypeRegistry {
    pub(crate) fn register_component_inner<T: crate::component::Component>(
        registry: &mut TypeRegistry,
        storage: StoragePolicy,
    ) -> Result<ComponentId, EcsError> {
        let type_id = TypeId::of::<T>();
        if let Some(&id) = registry.component_ids.get(&type_id) {
            if registry.components[id.0 as usize].storage != storage {
                return Err(error(
                    pi_ecs_types::error::ErrorKind::InvalidInput,
                    "组件的存储策略与既有登记不一致",
                ));
            }
            return Ok(id);
        }
        if registry.frozen {
            return Err(error(
                pi_ecs_types::error::ErrorKind::InvalidState,
                "注册表已冻结，不能新增组件",
            ));
        }
        let index = u32::try_from(registry.components.len()).map_err(|_| {
            error(
                pi_ecs_types::error::ErrorKind::ResourceExhausted,
                "组件数量超出 32 位编号容量",
            )
        })?;
        let id = ComponentId(index);
        registry.components.push(ComponentInfo {
            uses_node_pool: <T::Access as crate::component::ComponentPolicy<T>>::USES_NODE_POOL,
            id,
            type_id,
            name: std::any::type_name::<T>(),
            layout: Layout::new::<T>(),
            release: release_component::<T>,
            storage,
            tracking: crate::change_detection::TrackingDemand::default(),
        });
        registry.component_ids.insert(type_id, id);
        Ok(id)
    }
}

impl TypeRegistry {
    pub(crate) fn register_table_inner(
        registry: &mut TypeRegistry,
        components: &[ComponentId],
    ) -> Result<ArchetypeId, EcsError> {
        if registry.frozen {
            return Err(error(
                pi_ecs_types::error::ErrorKind::InvalidState,
                "注册表已冻结，不能新增 Table",
            ));
        }
        let mut canonical = Vec::with_capacity(components.len());
        for &component in components {
            let info = registry
                .components
                .get(component.0 as usize)
                .ok_or_else(|| {
                    error(
                        pi_ecs_types::error::ErrorKind::NotFound,
                        "Table 引用了未登记组件",
                    )
                })?;
            if info.storage == StoragePolicy::IndependentOnly {
                return Err(error(
                    pi_ecs_types::error::ErrorKind::InvalidInput,
                    "IndependentOnly 组件不能进入 Table",
                ));
            }
            canonical.push(component);
        }
        canonical.sort_unstable();
        if canonical.windows(2).any(|pair| pair[0] == pair[1]) {
            return Err(error(
                pi_ecs_types::error::ErrorKind::InvalidInput,
                "Table 组件集合不能重复",
            ));
        }
        let canonical = canonical.into_boxed_slice();
        if let Some(id) = registry.table_ids.get(&canonical) {
            return Ok(base_archetype(*id));
        }
        if registry.tables.len() >= usize::from(u16::MAX) {
            return Err(error(
                pi_ecs_types::error::ErrorKind::ResourceExhausted,
                "Table 数量超出 16 位编号容量",
            ));
        }
        let id = TableId(registry.tables.len() as u16);
        let layout = TableLayout::new(id, canonical.clone())?;
        registry.tables.push(layout);
        registry.table_ids.insert(canonical, id);
        Ok(base_archetype(id))
    }
}

impl TypeRegistry {
    pub(crate) fn freeze_inner(
        registry: &mut TypeRegistry,
        partition_count: usize,
    ) -> Result<(), EcsError> {
        if registry.frozen {
            return Ok(());
        }
        if !(1..=pi_ecs_types::entity::MAX_PARTITIONS).contains(&partition_count) {
            return Err(error(
                pi_ecs_types::error::ErrorKind::InvalidInput,
                "分区数量超出允许范围",
            ));
        }
        if registry.tables.len() > usize::from(u16::MAX) {
            return Err(error(
                pi_ecs_types::error::ErrorKind::ResourceExhausted,
                "Table 数量超出 16 位编号容量",
            ));
        }
        registry.ids_by_table = registry
            .tables
            .iter()
            .map(|layout| {
                std::sync::Mutex::new(HashMap::from([(layout.columns().into(), VariantId(0))]))
            })
            .collect();
        registry.frozen = true;
        Ok(())
    }
}

impl TypeRegistry {
    pub(crate) fn plan_archetype_inner(
        registry: &TypeRegistry,
        storage: &pi_ecs_storage::storage::WorldStorage,
        components: &[ComponentId],
    ) -> Result<crate::registry::ArchetypePlan, EcsError> {
        if !registry.frozen {
            return Err(error(
                pi_ecs_types::error::ErrorKind::InvalidState,
                "注册表尚未冻结",
            ));
        }
        let canonical = normalize(registry, components)?;
        let mut base: Option<&TableLayout> = None;
        for table in &registry.tables {
            if table
                .columns()
                .iter()
                .all(|component| canonical.contains(component))
                && base
                    .map(|current| table.columns().len() > current.columns().len())
                    .unwrap_or(true)
            {
                base = Some(table);
            }
        }
        let base = base.ok_or_else(|| {
            error(
                pi_ecs_types::error::ErrorKind::Internal,
                "没有可绑定的基础 Table",
            )
        })?;
        build_plan(registry, storage, base, canonical)
    }
}

impl TypeRegistry {
    pub(crate) fn plan_archetype_on_inner(
        registry: &TypeRegistry,
        storage: &pi_ecs_storage::storage::WorldStorage,
        base: ArchetypeId,
        components: &[ComponentId],
    ) -> Result<crate::registry::ArchetypePlan, EcsError> {
        if !registry.frozen {
            return Err(error(
                pi_ecs_types::error::ErrorKind::InvalidState,
                "注册表尚未冻结",
            ));
        }
        if base.variant.0 != 0 {
            return Err(error(
                pi_ecs_types::error::ErrorKind::InvalidInput,
                "register_archetype_on 的 base 必须是 variant=0",
            ));
        }
        let table = registry
            .tables
            .get(usize::from(base.table))
            .ok_or_else(|| {
                error(
                    pi_ecs_types::error::ErrorKind::NotFound,
                    "register_archetype_on 的 base Table 未登记",
                )
            })?;
        let canonical = normalize(registry, components)?;
        if !table
            .columns()
            .iter()
            .all(|component| canonical.contains(component))
        {
            return Err(error(
                pi_ecs_types::error::ErrorKind::InvalidInput,
                "register_archetype_on 的 components 必须包含 base 全部列",
            ));
        }
        build_plan(registry, storage, table, canonical)
    }
}

fn normalize(
    registry: &TypeRegistry,
    components: &[ComponentId],
) -> Result<Box<[ComponentId]>, EcsError> {
    let mut canonical = Vec::with_capacity(components.len());
    for &component in components {
        if registry.components.get(component.0 as usize).is_none() {
            return Err(error(
                pi_ecs_types::error::ErrorKind::NotFound,
                "原型引用了未登记组件",
            ));
        }
        canonical.push(component);
    }
    canonical.sort_unstable();
    if canonical.windows(2).any(|pair| pair[0] == pair[1]) {
        return Err(error(
            pi_ecs_types::error::ErrorKind::InvalidInput,
            "原型组件集合不能重复",
        ));
    }
    Ok(canonical.into_boxed_slice())
}

fn build_plan(
    registry: &TypeRegistry,
    storage: &pi_ecs_storage::storage::WorldStorage,
    base: &TableLayout,
    canonical: Box<[ComponentId]>,
) -> Result<crate::registry::ArchetypePlan, EcsError> {
    let table = base.id();
    let id = {
        let ids = registry.lock_archetype_ids(table);
        if let Some(&variant) = ids.get(canonical.as_ref()) {
            return Ok(crate::registry::ArchetypePlan {
                id: ArchetypeId { table, variant },
                canonical,
                archetype: None,
                is_new: false,
            });
        }
        next_variant(table, storage.variant_count(table))?
    };
    let (local, independent): (Vec<_>, Vec<_>) = canonical
        .iter()
        .copied()
        .filter(|id| base.columns().binary_search(id).is_err())
        .partition(|id| {
            registry.components[id.0 as usize].storage != StoragePolicy::IndependentOnly
        });
    let archetype = ArchetypeLayout::new(
        id,
        base.clone(),
        local.into_boxed_slice(),
        independent.into_boxed_slice(),
    );
    Ok(crate::registry::ArchetypePlan {
        id,
        canonical,
        archetype: Some(archetype),
        is_new: true,
    })
}

impl TypeRegistry {
    fn lock_archetype_ids(
        &self,
        table: TableId,
    ) -> std::sync::MutexGuard<'_, HashMap<Box<[ComponentId]>, VariantId>> {
        self.ids_by_table[usize::from(table)]
            .lock()
            .expect("Table 原型发布锁中毒")
    }

    pub(crate) fn find_archetype_id(
        &self,
        table: TableId,
        components: &[ComponentId],
    ) -> Option<ArchetypeId> {
        let variant = *self.lock_archetype_ids(table).get(components)?;
        Some(ArchetypeId { table, variant })
    }

    pub(crate) fn clear_archetypes_for_shutdown(&mut self) {
        self.ids_by_table.clear();
    }

    pub(super) fn publish_archetype_inner(
        &self,
        storage: &pi_ecs_storage::storage::WorldStorage,
        plan: crate::registry::ArchetypePlan,
        prepare_columns: impl FnOnce(
            &ArchetypeLayout,
        ) -> Result<Box<[pi_ecs_storage::column::Column]>, EcsError>,
    ) -> Result<ArchetypeId, EcsError> {
        let table = plan.id.table;
        let mut ids = self.lock_archetype_ids(table);
        if let Some(&variant) = ids.get(plan.canonical.as_ref()) {
            return Ok(ArchetypeId { table, variant });
        }
        let archetype = plan.archetype.expect("预览的已有原型不能消失");
        let id = next_variant(table, storage.variant_count(table))?;
        let archetype = archetype.with_variant(id.variant);
        ids.reserve(1);
        let columns = prepare_columns(&archetype)?;
        // SAFETY: this Table’s registration mutex serializes publication to its directory.
        unsafe { storage.publish_archetype(archetype, columns)? };
        ids.insert(plan.canonical, id.variant);
        Ok(id)
    }
}

fn base_archetype(table: TableId) -> ArchetypeId {
    ArchetypeId {
        table,
        variant: VariantId(0),
    }
}

fn next_variant(table: TableId, variant: usize) -> Result<ArchetypeId, EcsError> {
    if variant >= usize::from(u16::MAX) {
        return Err(error(
            pi_ecs_types::error::ErrorKind::ResourceExhausted,
            "原型变体数量超出 16 位编号容量",
        ));
    }
    Ok(ArchetypeId {
        table,
        variant: VariantId(variant as u16),
    })
}

impl TypeRegistry {
    pub(crate) fn component_inner(
        registry: &TypeRegistry,
        id: ComponentId,
    ) -> Option<&ComponentInfo> {
        registry.components.get(id.0 as usize)
    }
}

impl TypeRegistry {
    pub(crate) fn table_inner(registry: &TypeRegistry, id: TableId) -> Option<&TableLayout> {
        registry.tables.get(usize::from(id))
    }
}

impl TypeRegistry {
    pub(super) fn publish_archetype_with_columns_inner(
        &self,
        storage: &pi_ecs_storage::storage::WorldStorage,
        plan: crate::registry::ArchetypePlan,
    ) -> Result<ArchetypeId, EcsError> {
        // The shared append runs under the target Table’s archetype writer lock.
        self.publish_archetype_inner(storage, plan, |archetype| {
            let columns = archetype
                .local_components()
                .iter()
                .map(|&id| {
                    let info = self.component(id).expect("原型列组件未登记");
                    let mut column = pi_ecs_storage::column::Column::new(id, info.layout)?;
                    column.enable_tracking(info.tracking.added_tick, info.tracking.changed_tick);
                    Ok(column)
                })
                .collect::<Result<Box<[_]>, EcsError>>()?;
            Ok(columns)
        })
    }
}
