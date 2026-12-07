//! 寿命绑定会话的配对芯；只投影同源字段，不还原整份 World 引用。
use super::EntityScope;
use crate::{
    component::{Component, ComponentId, ComponentRead, ComponentWrite},
    owned_entity::OwnedEntity,
};
use pi_ecs_types::{
    entity::{AllocationDomain, Entity},
    error::EcsError,
};
impl<'s> EntityScope<'s> {
    pub(super) fn move_partition_inner(
        &mut self,
        request: crate::partition::PartitionMove,
    ) -> Result<(), EcsError> {
        use pi_ecs_types::{
            entity::EntityLocation,
            error::{ErrorKind, classified_error},
        };
        self.require_maintaining()?;
        // SAFETY: the partition count is fixed and the scope retains the World.
        if request.target.0 as usize >= unsafe { (*self.world.pointer.as_ptr()).partition_count } {
            return Err(classified_error(ErrorKind::InvalidInput, "目标分区未配置"));
        }
        let old = self
            .entities
            .locate(request.entity)
            .ok_or_else(|| classified_error(ErrorKind::NotFound, "迁区实体没有已发布位置"))?;
        let archetype = old.archetype();
        let new = EntityLocation::from_parts(
            request.target.0,
            old.archetype_row().index(),
            old.table_row(),
            archetype.table,
            archetype.variant,
        );
        self.entities.relocate(request.entity, new)
    }

    pub(super) fn delete_inner(&mut self, entity: Entity) -> Result<bool, EcsError> {
        self.require_maintaining()?;
        let zero = self.entities.release_strong(entity)?;
        if zero {
            self.pending_destruction.enqueue(entity);
        }
        Ok(zero)
    }
    pub(super) fn try_acquire_inner(&self, entity: Entity) -> Result<OwnedEntity<'s>, EcsError> {
        {
            self.require_maintaining()?;
            self.entities.acquire_strong(entity)?;
            Ok(OwnedEntity {
                entity,
                entities: self.entities,
                pending_destruction: self.pending_destruction,
                access: self.access,
            })
        }
    }
    pub(super) fn get_inner<'a, C: Component>(
        &'a self,
        entity: Entity,
    ) -> Result<Option<ComponentRead<'a, 's, C>>, EcsError> {
        {
            self.require_maintaining()?;
            let Some(location) = self.entities.locate(entity) else {
                return Ok(None);
            };
            let mut world = self.world;
            world.mutable = false;
            // SAFETY: 位置来自同源身份表且动态借用已结束；共享操作期无结构/写操作。
            Ok(unsafe { crate::world::World::read_component_at::<C>(world, entity, location) })
        }
    }
    pub(super) fn get_mut_inner<'a, C: Component>(
        &'a mut self,
        entity: Entity,
    ) -> Result<Option<ComponentWrite<'a, 's, C>>, EcsError> {
        {
            self.require_maintaining()?;
            let Some(location) = self.entities.locate(entity) else {
                return Ok(None);
            };
            // SAFETY: 位置同源；独占短借用排斥冲突值和节点操作，长寿命仅用于身份责任。
            Ok(unsafe {
                crate::world::World::scope_write_component_at::<C>(self.world, entity, location)
            })
        }
    }
    pub(super) fn require_maintaining(&self) -> Result<(), EcsError> {
        if self.access.mode.get() != crate::world::AccessMode::Maintaining {
            return Err(pi_ecs_types::error::classified_error(
                pi_ecs_types::error::ErrorKind::InvalidState,
                "实体作用域不再持有维护授权",
            ));
        }
        Ok(())
    }
    pub(super) fn insert_inner<B: crate::bundle::Bundle>(
        &mut self,
        domain: AllocationDomain,
        values: B,
    ) -> Result<OwnedEntity<'s>, EcsError> {
        {
            self.require_maintaining()?;
            // SAFETY: 独占操作期间没有冲突业务视图；只保留同源身份责任，复用宿主安装主体。
            unsafe { crate::world::World::install_insert(self.world, domain, None, None, values) }
        }
    }
    pub(super) fn change_archetype_inner<B: crate::bundle::Bundle>(
        &mut self,
        entity: Entity,
        added: B,
        removed: &[ComponentId],
    ) -> Result<(), EcsError> {
        {
            self.require_maintaining()?;
            // SAFETY: 独占操作排斥活组件视图；调用后仍由外层会话持有 Maintaining。
            unsafe {
                crate::world::World::change_archetype_in_cell(self.world, entity, added, removed)
            }
        }
    }
}

impl<'s> EntityScope<'s> {
    pub(super) fn query_inner<'a, Q: crate::query::QueryData>(
        &'a mut self,
        entity: Entity,
    ) -> Result<Q::Item<'a, 'a>, EcsError> {
        use crate::{
            query::{
                FetchStateResult, NoFilter, QueryAccessDeclaration, QueryFilter, missing_entity,
                unmatched_entity,
            },
            query_fetch::{FetchAccess, FetchBinding, FetchEntity, FetchScope, QueryFetch},
        };
        use pi_ecs_types::error::{ErrorKind, classified_error};
        self.require_maintaining()?;
        let root = self.world.pointer.as_ptr();
        // QueryData initialization receives a temporary shared World only to resolve types.
        let state = Q::init_state(unsafe { &*root })?;
        let data = Q::declare_access(&state)?;
        let declaration = QueryAccessDeclaration {
            data,
            filter: NoFilter::declare_access(&())?,
        }
        .to_access()?;
        if !declaration.tick_reads.is_empty() {
            return Err(classified_error(
                ErrorKind::InvalidState,
                "点查需要显式观察窗口",
            ));
        }
        let location = self
            .entities
            .locate(entity)
            .ok_or_else(|| missing_entity(entity))?;
        let target = FetchEntity::located(entity, location);
        let scope = FetchScope::Archetype {
            archetype: location.archetype(),
        };
        let binding = FetchBinding {
            storage: unsafe { &(*root).storage }
                .as_ref()
                .ok_or_else(|| classified_error(ErrorKind::InvalidState, "冻结点查存储缺失"))?,
        };
        let plan = match Q::init_fetch_state(&state, scope, &binding)? {
            FetchStateResult::Ready(plan) => plan,
            FetchStateResult::NotMatched => {
                return Err(unmatched_entity(entity));
            }
            FetchStateResult::NeedsVariants => {
                return Err(classified_error(
                    ErrorKind::InvalidState,
                    "具体原型不能请求变体",
                ));
            }
        };
        // 声明与 World 是令牌的独立字段；结果可保留 FetchAccess 至独占短借用结束。
        let tick = if declaration
            .components
            .iter()
            .any(|&(_, mode)| mode == crate::access::AccessMode::Write)
        {
            Some(unsafe { crate::world::World::advance_scope_tick(self.world) })
        } else {
            None
        };
        let declaration = self.point_declaration.insert(declaration);
        let access = FetchAccess {
            world: self.world,
            declaration,
            window: None,
            write_tick: tick,
            table_scan_end: None,
        };
        // SAFETY: 计划只绑定同源目标原型，Q 的声明已排除别名，且直到结果结束令牌保持独占。
        unsafe {
            let mut fetch = Q::Fetch::prepare(&access, scope, &state, &plan)?;
            Ok(fetch.fetch_at(&target))
        }
    }
}

impl EntityScope<'_> {
    pub(super) fn bind_read_query_inner<
        'a,
        Q: crate::query::ReadOnlyQueryData,
        F: crate::query::QueryFilter,
    >(
        &'a mut self,
        state: &'a mut crate::query::QueryState<Q, F>,
        window: Option<crate::change_detection::ChangeWindow>,
    ) -> Result<crate::query::Query<'a, Q, F>, EcsError> {
        use pi_ecs_types::error::{ErrorKind, classified_error};
        if window.is_some_and(|window| !window.is_valid()) {
            return Err(classified_error(
                ErrorKind::InvalidState,
                "观察窗口上界早于下界",
            ));
        }
        let mut cell = self.prepare_query_binding(state, window.is_some())?;
        cell.mutable = false;
        let access = crate::access::RunAccess {
            world: cell,
            declaration: state.host_access.as_ref().expect("查询声明已准备"),
            archetype_version: cell.archetype_revision().0,
        };
        Ok(crate::query::Query {
            binding: crate::query::QueryBinding {
                write_tick: None,
                window,
                access,
                state,
            },
        })
    }

    fn prepare_query_binding<'a, Q: crate::query::QueryData, F: crate::query::QueryFilter>(
        &'a mut self,
        state: &mut crate::query::QueryState<Q, F>,
        has_window: bool,
    ) -> Result<crate::unsafe_world_cell::UnsafeWorldCell<'a>, EcsError> {
        use crate::access::AccessTree;
        use pi_ecs_types::error::{ErrorKind, classified_error};
        self.require_maintaining()?;
        if state.host_access.is_none() {
            state.host_access = Some(AccessTree::Leaf(state.declaration()?.to_access()?));
        }
        let Some(AccessTree::Leaf(declaration)) = &state.host_access else {
            unreachable!()
        };
        if !has_window && (!F::IS_ARCHETYPAL || !declaration.tick_reads.is_empty()) {
            return Err(classified_error(
                ErrorKind::InvalidState,
                "查询需要显式观察窗口",
            ));
        }
        let cell = self.world.reborrow();
        let root = cell.pointer.as_ptr();
        // SAFETY: the exclusive scope borrow excludes live value and structural views.
        unsafe {
            state.refresh_cache(
                &(*root).registry,
                (*root).storage.as_ref(),
                cell.world_binding(),
            )?
        };
        Ok(cell)
    }

    pub(super) fn bind_query_inner<'a, Q: crate::query::QueryData, F: crate::query::QueryFilter>(
        &'a mut self,
        state: &'a mut crate::query::QueryState<Q, F>,
        last_run: Option<Option<crate::change_detection::ChangeTick>>,
    ) -> Result<crate::query::Query<'a, Q, F>, EcsError> {
        use crate::access::RunAccess;
        use pi_ecs_types::error::{ErrorKind, classified_error};
        self.require_maintaining()?;
        let root = self.world.pointer.as_ptr();
        // SAFETY: the scope owns the clock, and this short read does not create a value view.
        if last_run
            .flatten()
            .is_some_and(|last| unsafe { (*root).change_tick.next().age_of(last).is_none() })
        {
            return Err(classified_error(
                ErrorKind::InvalidState,
                "观察窗口上界早于下界",
            ));
        }
        let cell = self.prepare_query_binding(state, last_run.is_some())?;
        let write_tick = unsafe { crate::world::World::advance_scope_tick(cell) };
        Ok(crate::query::Query {
            binding: crate::query::QueryBinding {
                window: last_run.map(|last_run| crate::change_detection::ChangeWindow {
                    last_run,
                    this_run: write_tick,
                }),
                write_tick: Some(write_tick),
                access: RunAccess {
                    world: cell,
                    declaration: state.host_access.as_ref().expect("查询声明已准备"),
                    archetype_version: cell.archetype_revision().0,
                },
                state,
            },
        })
    }
}

impl EntityScope<'_> {
    pub(super) fn bind_alter_inner<'a>(
        &'a mut self,
        state: &'a mut crate::alter::AlterState,
    ) -> Result<crate::alter::Alter<'a>, EcsError> {
        self.require_maintaining()?;
        // SAFETY: the short exclusive scope borrow excludes component and structure views.
        unsafe { state.bind_in_scope(self.world.reborrow()) }
    }
}

impl<'s> EntityScope<'s> {
    pub(super) fn insert_with_inner<B, I>(
        &mut self,
        plan: &crate::insert::InsertPlan<B>,
        domain: AllocationDomain,
        values: I,
    ) -> Result<OwnedEntity<'s>, EcsError>
    where
        B: crate::bundle::SystemBundle<Shape = B> + 'static,
        I: crate::bundle::SystemBundle<Shape = B>,
    {
        self.require_maintaining()?;
        if self.world.world_binding() != plan.world_binding
            || self.world.archetype_revision().0 != plan.layout_epoch
        {
            return Err(pi_ecs_types::error::classified_error(
                pi_ecs_types::error::ErrorKind::InvalidState,
                "创建计划与当前 World 布局不同源",
            ));
        }
        // SAFETY: the short exclusive scope borrow excludes conflicting storage access.
        unsafe { crate::world::World::install_prepared_insert(self.world, plan, domain, values) }
    }
}
