//! 自定义 fetch 受限入口的配对芯；校验原授权后访问单槽。
use super::{FetchAccess, FetchEntity, FetchScope};
use crate::{
    archetype::Archetype,
    component::{Component, ComponentId, ComponentRead, ComponentWrite},
    world::World,
};
use pi_ecs_types::entity::{Entity, EntityLocation};
impl FetchEntity<'_> {
    pub(super) fn entity_inner(_entity: &FetchEntity) -> Entity {
        _entity.entity
    }
}
impl FetchEntity<'_> {
    pub(super) fn location_inner(_entity: &FetchEntity) -> EntityLocation {
        match &_entity.position {
            super::FetchPosition::Located(location) => *location,
            super::FetchPosition::Scan {
                entities,
                scope,
                table_row,
                archetype_row,
                location,
            } => *location.get_or_init(|| {
                let current = entities
                    .locate(_entity.entity)
                    .expect("发布行的实体位置缺失");
                assert_eq!(current.table_row(), *table_row);
                match scope {
                    FetchScope::Table { table } => assert_eq!(current.archetype().table, *table),
                    FetchScope::Archetype { archetype } => {
                        assert_eq!(current.archetype(), *archetype);
                        assert_eq!(current.archetype_row().index(), *archetype_row);
                    }
                }
                current
            }),
        }
    }
}
impl<'w> FetchAccess<'w> {
    pub(super) fn retain_inner(_access: &FetchAccess<'w>) -> FetchAccess<'w> {
        Self {
            world: _access.world,
            declaration: _access.declaration,
            window: _access.window,
            write_tick: _access.write_tick,
            table_scan_end: _access.table_scan_end,
        }
    }
}
impl<'w> FetchAccess<'w> {
    pub(super) fn read_inner<T: Component>(
        _access: &FetchAccess<'w>,
        _entity: &FetchEntity,
    ) -> Option<ComponentRead<'w, 'w, T>> {
        unsafe {
            let root = _access.world.pointer.as_ptr();
            let registry = &*std::ptr::addr_of!((*root).registry);
            let component = registry
                .component_ids
                .get(&std::any::TypeId::of::<T>())
                .expect("Fetch 读取未登记组件");
            assert!(
                _access
                    .declaration
                    .components
                    .iter()
                    .any(|(id, _)| id == component),
                "Fetch 缺少读权限"
            );
            let location = _entity.location();
            let archetype = (&*std::ptr::addr_of!((*root).storage))
                .as_ref()
                .expect("查询存储缺失")
                .archetype(location.archetype())
                .expect("Fetch 原型缺失");
            let has = |id: &ComponentId| archetype.layout().contains(*id);
            let scope = &_access.declaration.scope;
            assert!(
                scope.with.iter().all(has) && scope.without.iter().all(|id| !has(id)),
                "Fetch 实体超出授权范围"
            );
            World::read_component_at::<T>(_access.world, _entity.entity, location)
        }
    }
}
impl<'w> FetchAccess<'w> {
    pub(super) fn write_inner<T: Component>(
        access: &FetchAccess<'w>,
        entity: &FetchEntity,
    ) -> Option<ComponentWrite<'w, 'w, T>> {
        unsafe {
            use crate::access::AccessMode;
            assert!(access.world.mutable, "Fetch 来源未授权可变访问");
            let tick = access.write_tick.expect("Fetch 缺少写 tick");
            let root = access.world.pointer.as_ptr();
            let registry = &*std::ptr::addr_of!((*root).registry);
            let component = registry
                .component_ids
                .get(&std::any::TypeId::of::<T>())
                .expect("Fetch 写入未登记组件");
            assert!(
                access
                    .declaration
                    .components
                    .contains(&(*component, AccessMode::Write)),
                "Fetch 缺少组件写权限"
            );
            let location = entity.location();
            let archetype = (&*std::ptr::addr_of!((*root).storage))
                .as_ref()
                .expect("查询存储缺失")
                .archetype(location.archetype())
                .expect("Fetch 原型缺失");
            let has = |id: &ComponentId| archetype.layout().contains(*id);
            let scope = &access.declaration.scope;
            assert!(
                scope.with.iter().all(has) && scope.without.iter().all(|id| !has(id)),
                "Fetch 实体超出授权范围"
            );
            // SAFETY: the caller excludes overlapping results; the checks above validate the original leaf.
            World::write_component_at::<T>(access.world, entity.entity, location, tick)
        }
    }
}
impl World {
    pub(super) fn component_id_inner<T: Component>(world: &World) -> Option<ComponentId> {
        world
            .registry
            .component_ids
            .get(&std::any::TypeId::of::<T>())
            .copied()
    }
}

impl super::FetchBinding<'_> {
    pub(super) fn column_address_inner(
        &self,
        _table: pi_ecs_types::entity::TableId,
        _column: pi_ecs_storage::table::ColumnId,
    ) -> Result<std::ptr::NonNull<pi_ecs_storage::column::Column>, pi_ecs_types::error::EcsError>
    {
        return self
            .storage
            .table(_table)
            .and_then(|table| table.column_address(_column))
            .ok_or_else(|| {
                pi_ecs_types::error::classified_error(
                    pi_ecs_types::error::ErrorKind::NotFound,
                    "列绑定不存在",
                )
            });
    }
    pub(super) fn independent_address_inner(
        &self,
        _component: ComponentId,
    ) -> Result<
        std::ptr::NonNull<pi_ecs_storage::independent_storage::IndependentStorage>,
        pi_ecs_types::error::EcsError,
    > {
        return self.storage.independent_address(_component).ok_or_else(|| {
            pi_ecs_types::error::classified_error(
                pi_ecs_types::error::ErrorKind::NotFound,
                "独立存储绑定不存在",
            )
        });
    }
}

impl FetchScope {
    pub(super) fn identity_inner(_archetype: &Archetype) -> Self {
        Self::Archetype {
            archetype: _archetype.id(),
        }
    }
}

use super::{FetchBinding, FetchPosition};
use pi_ecs_types::{entity::ArchetypeId, error::EcsError};

impl<'a> FetchEntity<'a> {
    pub(super) fn located_shell_inner(entity: Entity, location: EntityLocation) -> Self {
        Self {
            entity,
            position: FetchPosition::Located(location),
        }
    }

    pub(super) fn scan_shell_inner(
        entity: Entity,
        entities: &'a crate::entity_store::EntityStore,
        scope: FetchScope,
        table_row: u32,
        archetype_row: u32,
    ) -> Self {
        Self {
            entity,
            position: FetchPosition::Scan {
                entities,
                scope,
                table_row,
                archetype_row,
                location: std::cell::OnceCell::new(),
            },
        }
    }

    pub(super) fn table_row_shell_inner(&self) -> u32 {
        match &self.position {
            FetchPosition::Located(location) => location.table_row(),
            FetchPosition::Scan { table_row, .. } => *table_row,
        }
    }

    pub(super) fn archetype_row_shell_inner(&self) -> u32 {
        match &self.position {
            FetchPosition::Located(location) => location.archetype_row().index(),
            FetchPosition::Scan {
                scope: FetchScope::Archetype { .. },
                archetype_row,
                ..
            } => *archetype_row,
            FetchPosition::Scan { .. } => self.location().archetype_row().index(),
        }
    }

    pub(super) fn scope_shell_inner(&self) -> FetchScope {
        match &self.position {
            FetchPosition::Located(location) => FetchScope::Archetype {
                archetype: location.archetype(),
            },
            FetchPosition::Scan { scope, .. } => *scope,
        }
    }
}

impl FetchBinding<'_> {
    pub(super) fn archetype_column_address_shell_inner(
        &self,
        archetype: ArchetypeId,
        column: pi_ecs_storage::table::ColumnId,
    ) -> Result<std::ptr::NonNull<pi_ecs_storage::column::Column>, EcsError> {
        self.storage
            .archetype_column_address(archetype, column)
            .ok_or_else(|| {
                pi_ecs_types::error::classified_error(
                    pi_ecs_types::error::ErrorKind::NotFound,
                    "原型列缺失",
                )
            })
    }
}
