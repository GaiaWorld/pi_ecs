//! 查询配对芯。
use super::{BatchQueryError, Query, QueryLookupCursor, ReadOnlyItem};

#[cfg(test)]
mod registration_tests {
    use super::*;
    use crate::{
        component::{Component, PlainAccess, StoragePolicy},
        query::{FetchStateResult, QueryDataDeclaration, QueryFilterDeclaration},
        query_fetch::*,
    };
    struct Value;
    impl Component for Value {
        type Access = PlainAccess;
    }
    #[test]
    fn host_query_creation_reuses_registration_contract() {
        let mut world = World::new().unwrap();
        assert!(world.query_state::<Tracked>().is_err());
        world
            .register_component::<Value>(StoragePolicy::IndependentOnly)
            .unwrap();
        world.finish_registration().unwrap();
        let mut filtered = world.query_state_filtered::<Tracked, Filter>().unwrap();
        let mut plain = world.query_state::<Tracked>().unwrap();
        assert!(filtered.declaration().unwrap().filter.tracking[0].changed);
        assert!(plain.declaration().unwrap().filter.tracking.is_empty());
        filtered.unregister_tracking(&mut world).unwrap();
        plain.unregister_tracking(&mut world).unwrap();
    }

    #[test]
    fn host_query_checks_world_and_reports_unpublished_entities() {
        let mut world = World::new().unwrap();
        let mut foreign = World::new().unwrap();
        world
            .register_component::<Value>(StoragePolicy::IndependentOnly)
            .unwrap();
        world.finish_registration().unwrap();
        foreign.finish_registration().unwrap();
        let archetype = pi_ecs_types::entity::ArchetypeId {
            table: pi_ecs_types::entity::TableId(0),
            variant: pi_ecs_types::entity::VariantId(0),
        };
        let storage = world.storage.as_mut().unwrap();
        let row = storage
            .table_mut(pi_ecs_types::entity::TableId(0))
            .unwrap()
            .claim_row()
            .unwrap();
        let live = world
            .entities
            .allocate(
                pi_ecs_types::entity::AllocationDomain(0),
                pi_ecs_types::entity::EntityLocation::from_parts(
                    0,
                    0,
                    row.index(),
                    pi_ecs_types::entity::TableId(0),
                    pi_ecs_types::entity::VariantId(0),
                ),
            )
            .unwrap();
        storage.append_member(archetype, live, row).unwrap();
        storage
            .table_mut(pi_ecs_types::entity::TableId(0))
            .unwrap()
            .publish_row(row, live)
            .unwrap();
        let mut state = world
            .query_state_filtered::<(crate::query_data::Has<Value>,), Filter>()
            .unwrap();
        assert!(
            foreign
                .entity_scope(|scope| scope.bind_read_query(&mut state).map(drop))
                .is_err()
        );
        let tick = world.read_change_tick();
        world
            .entity_scope(|scope| {
                let query = scope.bind_read_query_with_window(
                    &mut state,
                    crate::change_detection::ChangeWindow {
                        last_run: None,
                        this_run: tick,
                    },
                )?;
                let entity = Entity::default();
                let error = query.get(entity).unwrap_err();
                assert_eq!(
                    *error.current_context(),
                    pi_ecs_types::error::ErrorKind::NotFound
                );
                assert_eq!(query.get(live).unwrap(), (false,));
                assert_eq!(query.get_many([live, live]).unwrap(), [(false,), (false,)]);
                let batch = query.get_many([live, entity]).unwrap_err();
                assert_eq!(
                    batch
                        .downcast_ref::<crate::query::BatchQueryContext>()
                        .unwrap()
                        .index,
                    1
                );
                assert_eq!(query.iter().unwrap().collect::<Vec<_>>(), vec![(false,)]);
                Ok(())
            })
            .unwrap();
        let mut state = world
            .query_state_filtered::<crate::query_data::Has<Value>, Filter>()
            .unwrap();
        let before = world.read_change_tick();
        assert!(
            world
                .entity_scope(|scope| scope
                    .query::<crate::query_data::Has<Value>>(Entity::default())
                    .map(drop))
                .is_err()
        );
        assert_eq!(world.read_change_tick(), before);
        world
            .entity_scope(|scope| {
                let mut query = scope.bind_query_since(&mut state, Some(before))?;
                assert!(query.this_run().is_some_and(|tick| tick > before));
                let aliased = query.get_many_mut([live, live]).unwrap_err();
                assert_eq!(
                    *aliased.current_context(),
                    pi_ecs_types::error::ErrorKind::Conflict
                );
                assert_eq!(query.get_many_mut([live]).unwrap(), [false]);
                assert!(!query.get_mut(live).unwrap());
                assert_eq!(query.iter_mut().unwrap().collect::<Vec<_>>(), vec![false]);
                assert!(!scope.query::<crate::query_data::Has<Value>>(live)?);
                assert!(!scope.bind_query(&mut state)?.get_mut(live)?);
                assert!(scope.bind_read_query(&mut state)?.get(live).is_ok());
                Ok(())
            })
            .unwrap();
        let leaf =
            crate::access::AccessTree::Leaf(state.declaration().unwrap().to_access().unwrap());
        let tick = world.read_change_tick();
        let window = crate::change_detection::ChangeWindow {
            last_run: None,
            this_run: tick,
        };
        world
            .schedule_scope(|world| {
                let version = world.layout_epoch;
                // SAFETY: this leaf is the exact registered descriptor and has no sibling.
                unsafe {
                    world.system_scope(&leaf, version, |access| -> Result<(), EcsError> {
                        let access = access.refresh_query(&mut state)?;
                        let mut lookup = access.bind_lookup(&mut state, window)?;
                        assert!(!lookup.get(live)?);
                        assert!(!lookup.get_mut(live)?);
                        Ok(())
                    })??;
                    world.system_scope(&leaf, version, |access| -> Result<(), EcsError> {
                        let query = access.bind_query(&mut state, window)?;
                        assert!(!query.get(live)?);
                        Ok(())
                    })??;
                    world.system_scope(&leaf, version, |access| {
                        let mut query = access.bind_query(&mut state, window)?;
                        assert_eq!(query.this_run().unwrap(), tick);
                        assert!(!query.get_mut(live)?);
                        Ok(())
                    })?
                }
            })
            .unwrap();
    }

    struct Tracked;
    struct TrackedFetch;

    // SAFETY: 测试抓取器只产出 ()，不访问 World 或业务值。
    unsafe impl<'w> crate::query_fetch::QueryFetch<'w, Tracked> for TrackedFetch {
        unsafe fn prepare(
            _: &crate::query_fetch::FetchAccess<'w>,
            _: FetchScope,
            _: &crate::component::ComponentId,
            _: &(),
        ) -> Result<Self, EcsError> {
            Ok(Self)
        }

        unsafe fn fetch_at<'a>(&mut self, _: &crate::query_fetch::FetchEntity)
        where
            'w: 'a,
        {
        }
    }

    // SAFETY: 此描述只声明 tick 需求，不访问业务值，Item 为 ()。
    unsafe impl QueryData for Tracked {
        type ReadOnly = Self;
        type Item<'a, 'w> = ();
        type State = crate::component::ComponentId;
        type FetchState = ();
        type Fetch<'w> = TrackedFetch;
        fn init_state(world: &World) -> Result<Self::State, EcsError> {
            Ok(world.component_id::<Value>().unwrap())
        }
        fn declare_access(id: &Self::State) -> Result<QueryDataDeclaration, EcsError> {
            Ok(QueryDataDeclaration {
                components: Box::new([]),
                tracking: vec![crate::tracking::ComponentTickDemand {
                    component: *id,
                    added: true,
                    changed: false,
                }]
                .into(),
                tick_reads: Box::new([]),
            })
        }
        fn init_fetch_state(
            _: &Self::State,
            _: FetchScope,
            _: &FetchBinding<'_>,
        ) -> Result<FetchStateResult<()>, EcsError> {
            Ok(FetchStateResult::Ready(()))
        }
    }
    unsafe impl ReadOnlyQueryData for Tracked {}

    struct Filter;
    // SAFETY: 过滤恒真，不读取值，只贡献本组件 changed 需求。
    unsafe impl QueryFilter for Filter {
        const IS_ARCHETYPAL: bool = true;
        type State = crate::component::ComponentId;
        type FetchState = ();
        type Fetch<'w> = crate::query::NoFilterFetch;
        fn init_state(world: &World) -> Result<Self::State, EcsError> {
            Tracked::init_state(world)
        }
        fn declare_access(id: &Self::State) -> Result<QueryFilterDeclaration, EcsError> {
            Ok(QueryFilterDeclaration {
                expression: crate::query_filter::FilterExpression::All,
                tracking: vec![crate::tracking::ComponentTickDemand {
                    component: *id,
                    added: false,
                    changed: true,
                }]
                .into(),
                tick_reads: Box::new([]),
            })
        }
        fn init_fetch_state(
            _: &Self::State,
            _: FetchScope,
            _: &FetchBinding<'_>,
        ) -> Result<FetchStateResult<()>, EcsError> {
            Ok(FetchStateResult::Ready(()))
        }
        unsafe fn prepare<'w>(
            _: &FetchAccess<'w>,
            _: FetchScope,
            _: &Self::State,
            _: &(),
        ) -> Result<crate::query::NoFilterFetch, EcsError> {
            Ok(crate::query::NoFilterFetch)
        }
    }
    // Seam: QueryState 登记/注销到 World::apply_tracking 的完整需求链。
    #[test]
    fn rc_tracking_real_queries_keep_independent_global_demands() {
        let mut world = World::new().unwrap();
        let component = world
            .register_component::<Value>(StoragePolicy::IndependentOnly)
            .unwrap();
        world.finish_registration().unwrap();
        let mut first = QueryState::<Tracked, Filter>::new(&mut world).unwrap();
        let mut second = QueryState::<Tracked, Filter>::new(&mut world).unwrap();
        world.apply_tracking().unwrap();
        let enabled = world.read_change_tick();
        first.unregister_tracking(&mut world).unwrap();
        world.apply_tracking().unwrap();
        let demand = world.registry.component(component).unwrap().tracking;
        assert!(demand.added_tick && demand.changed_tick);
        assert_eq!(world.read_change_tick(), enabled);
        second.unregister_tracking(&mut world).unwrap();
        world.apply_tracking().unwrap();
        let demand = world.registry.component(component).unwrap().tracking;
        assert!(!demand.added_tick && !demand.changed_tick);
        assert_eq!(world.read_change_tick(), enabled);
        world.close().unwrap();
    }

    #[test]
    fn query_registration_stopped_cleanup_preserves_other_queries() {
        let mut world = World::new().unwrap();
        world
            .register_component::<Value>(StoragePolicy::IndependentOnly)
            .unwrap();
        world.finish_registration().unwrap();
        let mut state = QueryState::<Tracked, Filter>::new(&mut world).unwrap();
        assert!(
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let _ = world.schedule_scope::<()>(|_| panic!("停止运行"));
            }))
            .is_err()
        );
        assert!(world.is_stopped());
        assert!(QueryState::<Tracked, Filter>::new(&mut world).is_err());
        state.unregister_tracking(&mut world).unwrap();
        assert!(world.tracking.queries.is_empty());
        world.close().unwrap();
    }
    #[test]
    fn builtin_query_descriptors_preserve_presence_and_filter_tick_reads() {
        use crate::{
            query::QueryItemPresence,
            query_data::Has,
            query_filter::{Changed, Or, With},
        };
        let mut world = World::new().unwrap();
        let id = world
            .register_component::<Value>(StoragePolicy::IndependentOnly)
            .unwrap();
        world.finish_registration().unwrap();
        type Data = (Option<&'static Value>, Has<Value>);
        type Filter = Or<(With<Value>, Changed<Value>)>;
        let mut state = QueryState::<Data, Filter>::new(&mut world).unwrap();
        let declaration = state.declaration().unwrap();
        assert_eq!(declaration.data.components.len(), 1);
        assert_eq!(
            declaration.data.components[0].presence,
            QueryItemPresence::Optional
        );
        assert_eq!(declaration.filter.tick_reads.as_ref(), &[id]);
        assert!(declaration.filter.tracking[0].changed);
        assert!(
            matches!(declaration.filter.expression, crate::query_filter::FilterExpression::Or(children) if children.len() == 2)
        );
        assert!(QueryState::<(&Value, &mut Value)>::new(&mut world).is_err());
        state.unregister_tracking(&mut world).unwrap();
    }

    #[test]
    fn query_declaration_rejects_write_aliases_and_keeps_tick_reads_separate() {
        use crate::access::AccessMode;
        use crate::query::{QueryComponentAccess, QueryItemPresence};
        let id = crate::component::ComponentId(0);
        let mut declaration = QueryAccessDeclaration {
            data: QueryDataDeclaration {
                components: vec![QueryComponentAccess {
                    component: id,
                    mode: AccessMode::Write,
                    presence: QueryItemPresence::Required,
                }]
                .into(),
                tracking: Box::new([]),
                tick_reads: vec![id].into(),
            },
            filter: QueryFilterDeclaration {
                expression: crate::query_filter::FilterExpression::Changed(id),
                tracking: Box::new([]),
                tick_reads: vec![id].into(),
            },
        };
        let access = declaration.to_access().unwrap();
        assert_eq!(access.components.as_ref(), &[(id, AccessMode::Write)]);
        assert_eq!(access.tick_reads.as_ref(), &[id]);
        declaration.data.components = vec![
            QueryComponentAccess {
                component: id,
                mode: AccessMode::Write,
                presence: QueryItemPresence::Required,
            },
            QueryComponentAccess {
                component: id,
                mode: AccessMode::Read,
                presence: QueryItemPresence::Optional,
            },
        ]
        .into();
        assert!(declaration.to_access().is_err());
        for item in &mut declaration.data.components {
            item.mode = AccessMode::Read;
        }
        declaration.filter.expression = crate::query_filter::FilterExpression::Or(vec![
            crate::query_filter::FilterExpression::With(id),
        ]);
        let access = declaration.to_access().unwrap();
        assert_eq!(access.components.len(), 1);
        assert!(access.scope.with.is_empty() && access.scope.without.is_empty());
        declaration.filter.expression = crate::query_filter::FilterExpression::Without(id);
        assert!(declaration.to_access().is_err());
    }
    #[test]
    fn system_query_registration_uses_root_scope_and_cleans_up() {
        let mut world = World::new().unwrap();
        world
            .register_component::<Value>(StoragePolicy::IndependentOnly)
            .unwrap();
        world.finish_registration().unwrap();
        let mut state = world
            .schedule_scope(|world| {
                world.parameter_registration_scope(|mut registration| {
                    registration.query_state::<Tracked, Filter>()
                })
            })
            .unwrap();
        world
            .parameter_unregistration_scope(|mut registration| {
                registration.unregister_query(&mut state)
            })
            .unwrap();
        assert!(world.tracking.queries.is_empty());
        world.close().unwrap();
    }
    #[test]
    fn query_tracking_registration_is_independent_and_cross_world_preserves_responsibility() {
        let mut world = World::new().unwrap();
        world
            .register_component::<Value>(StoragePolicy::IndependentOnly)
            .unwrap();
        world.finish_registration().unwrap();
        let mut other = World::new().unwrap();
        other.finish_registration().unwrap();
        assert!(
            world
                .schedule_scope(|world| {
                    assert!(QueryState::<Tracked, Filter>::new(world).is_err());
                    Ok(())
                })
                .is_ok()
        );
        let mut first = QueryState::<Tracked, Filter>::new(&mut world).unwrap();
        let declaration = first.declaration().unwrap();
        assert_eq!(declaration.data.tracking.len(), 1);
        assert_eq!(declaration.filter.tracking.len(), 1);
        let mut second = QueryState::<Tracked, Filter>::new(&mut world).unwrap();
        assert!(first.unregister_tracking(&mut other).is_err());
        assert_eq!(world.tracking.queries.len(), 2);
        let demands = world.tracking.queries.values().next().unwrap();
        assert_eq!(demands.len(), 1);
        assert!(demands[0].added && demands[0].changed);
        first.unregister_tracking(&mut world).unwrap();
        first.unregister_tracking(&mut world).unwrap();
        assert_eq!(world.tracking.queries.len(), 1);
        second.unregister_tracking(&mut world).unwrap();
        assert!(world.tracking.queries.is_empty());
        world.close().unwrap();
        other.close().unwrap();
    }
}

impl QueryAccessDeclaration {
    pub(crate) fn to_access_inner(
        _declaration: &QueryAccessDeclaration,
    ) -> Result<AccessDeclaration, EcsError> {
        use crate::access::{AccessMode, EntityScope, StructuralAccess};
        use crate::query::QueryItemPresence;
        use crate::query_filter::FilterExpression;
        let mut components = Vec::new();
        let mut with = Vec::new();
        let mut without = Vec::new();
        for item in &_declaration.data.components {
            if let Some((_, mode)) = components.iter().find(|(id, _)| *id == item.component) {
                if *mode == AccessMode::Write || item.mode == AccessMode::Write {
                    return Err(pi_ecs_types::error::classified_error(
                        pi_ecs_types::error::ErrorKind::InvalidInput,
                        "查询数据存在可变别名",
                    ));
                }
            } else {
                components.push((item.component, item.mode));
            }
            if item.presence == QueryItemPresence::Required {
                with.push(item.component);
            }
        }
        fn collect(
            expression: &FilterExpression,
            with: &mut Vec<crate::component::ComponentId>,
            without: &mut Vec<crate::component::ComponentId>,
        ) -> bool {
            match expression {
                FilterExpression::All => true,
                FilterExpression::With(id)
                | FilterExpression::Added(id)
                | FilterExpression::Changed(id) => {
                    with.push(*id);
                    true
                }
                FilterExpression::Without(id) => {
                    without.push(*id);
                    true
                }
                FilterExpression::And(children) => {
                    let mut narrow = true;
                    for child in children {
                        narrow &= collect(child, with, without);
                    }
                    narrow
                }
                FilterExpression::None | FilterExpression::Or(_) => false,
            }
        }
        if !collect(&_declaration.filter.expression, &mut with, &mut without) {
            with.clear();
            without.clear();
        }
        with.sort_unstable();
        with.dedup();
        without.sort_unstable();
        without.dedup();
        if with.iter().any(|id| without.contains(id)) {
            return Err(pi_ecs_types::error::classified_error(
                pi_ecs_types::error::ErrorKind::InvalidInput,
                "查询结构声明矛盾",
            ));
        }
        let mut tick_reads = _declaration.data.tick_reads.to_vec();
        tick_reads.extend_from_slice(&_declaration.filter.tick_reads);
        tick_reads.sort_unstable();
        tick_reads.dedup();
        Ok(AccessDeclaration {
            resources: Box::new([]),
            multi_resources: Box::new([]),
            components: components.into(),
            tick_reads: tick_reads.into(),
            reads_entities: true,
            scope: EntityScope {
                with: with.into(),
                without: without.into(),
            },
            structure: StructuralAccess::None,
            observations: Box::new([]),
        })
    }
}
impl<Q: QueryData, F: QueryFilter> QueryState<Q, F> {
    pub(crate) fn declaration_inner(
        _state: &QueryState<Q, F>,
    ) -> Result<QueryAccessDeclaration, EcsError> {
        Ok(QueryAccessDeclaration {
            data: Q::declare_access(&_state.data_state)?,
            filter: F::declare_access(&_state.filter_state)?,
        })
    }
}
use crate::{
    access::AccessDeclaration,
    query::{QueryAccessDeclaration, QueryData, QueryFilter, QueryState, ReadOnlyQueryData},
    world::World,
};
use pi_ecs_types::{entity::Entity, error::EcsError};
impl<Q: QueryData, F: QueryFilter> super::QueryBinding<'_, Q, F> {
    pub(crate) fn read_access(&self) -> Result<crate::query_fetch::FetchAccess<'_>, EcsError> {
        let mut access = self.access.fetch_access()?;
        access.window = self.window;
        access.world.mutable = false;
        Ok(access)
    }

    pub(crate) fn write_access(&self) -> Result<crate::query_fetch::FetchAccess<'_>, EcsError> {
        let mut access = self.read_access()?;
        access.world = self.access.world.reborrow();
        access.write_tick = self.write_tick;
        Ok(access)
    }

    pub(crate) fn get_mut(&mut self, entity: Entity) -> Result<Q::Item<'_, '_>, EcsError> {
        let access = self.write_access()?;
        // SAFETY: the exclusive binding borrow prevents conflicting results.
        unsafe { QueryState::<Q, F>::fetch_one(self.state, &access, entity) }
    }
}

impl<Q: QueryData, F: QueryFilter> super::QueryBinding<'_, Q, F> {
    pub(crate) fn get(&self, entity: Entity) -> Result<super::ReadOnlyItem<'_, '_, Q>, EcsError> {
        // 设计已确认：从原授权派生只读令牌 → 按原计划定位并执行过滤 →
        // 用投影描述绑定同一计划 → 形成共享结果。任一步失败都不写值或推进 tick。
        let access = self.read_access()?;
        // SAFETY: projection shares the exact original state and does not write.
        let (target, mut fetch) = unsafe {
            QueryState::<Q, F>::prepare_projected_target::<Q::ReadOnly>(
                self.state, &access, entity,
            )?
        };
        Ok(unsafe { crate::query_fetch::QueryFetch::fetch_at(&mut fetch, &target) })
    }
}

impl<Q: QueryData, F: QueryFilter> QueryState<Q, F> {
    pub(crate) fn new_registered(
        _world: &mut crate::world::World,
    ) -> Result<crate::query::QueryState<Q, F>, pi_ecs_types::error::EcsError> {
        query_registration_gate(_world, false)?;
        Self::register_in_scope(_world)
    }
}
impl<Q: crate::query::QueryData, F: crate::query::QueryFilter> crate::query::QueryState<Q, F> {
    pub(super) fn unregister_tracking_inner(
        &mut self,
        _world: &mut crate::world::World,
    ) -> Result<(), pi_ecs_types::error::EcsError> {
        query_registration_gate(_world, true)?;
        Self::unregister_in_scope(self, _world)
    }
}

fn query_error(message: &'static str) -> EcsError {
    pi_ecs_types::error::classified_error(pi_ecs_types::error::ErrorKind::InvalidState, message)
}
fn query_registration_gate(world: &World, unregister: bool) -> Result<(), EcsError> {
    let mode = world.access.mode.get();
    let allowed = matches!(mode, crate::world::AccessMode::Idle)
        || (unregister && matches!(mode, crate::world::AccessMode::Stopped));
    if !allowed
        || world.shutdown != crate::shutdown::ShutdownState::Open
        || (!unregister && !world.registry.frozen)
    {
        return Err(query_error("查询登记要求冻结静止 World"));
    }
    Ok(())
}
impl<Q: QueryData, F: QueryFilter> QueryState<Q, F> {
    pub(crate) fn register_in_scope(world: &mut World) -> Result<Self, EcsError> {
        let data_state = Q::init_state(world)?;
        let filter_state = F::init_state(world)?;
        let declaration = QueryAccessDeclaration {
            data: Q::declare_access(&data_state)?,
            filter: F::declare_access(&filter_state)?,
        };
        let access = declaration.to_access()?;
        for component in access
            .components
            .iter()
            .map(|(id, _)| id)
            .chain(access.tick_reads.iter())
            .chain(access.scope.with.iter())
            .chain(access.scope.without.iter())
        {
            if world
                .registry
                .components
                .get(component.0 as usize)
                .is_none()
            {
                return Err(query_error("查询声明组件未登记"));
            }
        }
        let mut demands: Vec<crate::tracking::ComponentTickDemand> = Vec::new();
        for demand in declaration
            .data
            .tracking
            .iter()
            .chain(declaration.filter.tracking.iter())
        {
            if world
                .registry
                .components
                .get(demand.component.0 as usize)
                .is_none()
            {
                return Err(query_error("查询追踪组件未登记"));
            }
            if !demand.added && !demand.changed {
                continue;
            }
            if let Some(existing) = demands
                .iter_mut()
                .find(|entry| entry.component == demand.component)
            {
                existing.added |= demand.added;
                existing.changed |= demand.changed;
            } else {
                demands.push(crate::tracking::ComponentTickDemand {
                    component: demand.component,
                    added: demand.added,
                    changed: demand.changed,
                });
            }
        }
        let tracking_registration = if demands.is_empty() {
            None
        } else {
            Some(crate::tracking::TickDemandRegistration {
                world_binding: world.binding,
                id: world.tracking.queries.insert(demands.into()),
            })
        };
        Ok(QueryState {
            host_access: None,
            tracking_registration,
            tracking_unregistered: false,
            data_state,
            filter_state,
            bound_world: Some(world.binding),
            cache: crate::query::WorldQueryCache {
                first_table: pi_ecs_types::entity::TableId(0),
                tables: Box::new([]),
            },
        })
    }
    pub(crate) fn unregister_in_scope(state: &mut Self, world: &mut World) -> Result<(), EcsError> {
        if state.bound_world != Some(world.binding) {
            return Err(query_error("查询来自其他 World"));
        }
        if let Some(registration) = &state.tracking_registration {
            if registration.world_binding != world.binding
                || !world.tracking.queries.contains_key(registration.id)
            {
                return Err(query_error("查询追踪责任失效"));
            }
        }
        if let Some(registration) = state.tracking_registration.take() {
            world.tracking.queries.remove(registration.id);
        }
        state.host_access = None;
        state.cache = crate::query::WorldQueryCache {
            first_table: pi_ecs_types::entity::TableId(0),
            tables: Box::new([]),
        };
        state.tracking_unregistered = true;
        Ok(())
    }
}
pub(crate) fn missing_entity(entity: Entity) -> EcsError {
    pi_ecs_types::error::classified_error(
        pi_ecs_types::error::ErrorKind::NotFound,
        "实体无已发布位置",
    )
    .attach(crate::query::QueryEntityContext::NoSuchEntity(entity))
}

pub(crate) fn unmatched_entity(entity: Entity) -> EcsError {
    pi_ecs_types::error::classified_error(
        pi_ecs_types::error::ErrorKind::InvalidInput,
        "实体不匹配查询",
    )
    .attach(crate::query::QueryEntityContext::NotMatched(entity))
}

impl<Q: QueryData, F: QueryFilter> QueryState<Q, F> {
    pub(crate) fn refresh_cache(
        &mut self,
        registry: &crate::registry::TypeRegistry,
        storage: Option<&pi_ecs_storage::storage::WorldStorage>,
        identity: crate::world::WorldBinding,
    ) -> Result<(), EcsError> {
        use crate::query::{QueryTable, WorldQueryCache};
        if !registry.frozen || self.tracking_unregistered || self.bound_world != Some(identity) {
            return Err(query_error("查询未登记或与冻结 World 不同源"));
        }
        let binding = crate::query_fetch::FetchBinding {
            storage: storage.ok_or_else(|| query_error("冻结查询存储缺失"))?,
        };
        if !self.cache.tables.is_empty() {
            // Each variant directory has a stable published prefix. Bind only its new suffix.
            let first = usize::from(self.cache.first_table);
            let mut touched = Vec::new();
            let result = (|| {
                for (index, entry) in self.cache.tables.iter_mut().enumerate() {
                    let QueryTable::Variants { map, entries } = entry else {
                        continue;
                    };
                    let table = pi_ecs_types::entity::TableId((first + index) as u16);
                    let end = binding.storage.variant_count(table);
                    if map.len() == end {
                        continue;
                    }
                    touched.push((index, map.len(), entries.len()));
                    for variant in map.len()..end {
                        let id = pi_ecs_types::entity::ArchetypeId {
                            table,
                            variant: pi_ecs_types::entity::VariantId(variant as u16),
                        };
                        let archetype = binding.storage.archetype(id).expect("已发布原型缺失");
                        entry.bind_variant(
                            &self.data_state,
                            &self.filter_state,
                            archetype,
                            &binding,
                        )?;
                    }
                }
                Ok(())
            })();
            if let Err(error) = result {
                for (index, map_len, entry_len) in touched {
                    if let QueryTable::Variants { map, entries } = &mut self.cache.tables[index] {
                        map.truncate(map_len);
                        entries.truncate(entry_len);
                    }
                }
                return Err(error);
            }
            return Ok(());
        }
        // storage cannot be replaced; its fixed container roots survive variant append.
        let mut tables = registry
            .tables
            .iter()
            .map(|layout| {
                QueryTable::<Q, F>::bind_table(
                    &self.data_state,
                    &self.filter_state,
                    layout,
                    &binding,
                )
            })
            .collect::<Result<Vec<_>, _>>()?;
        for archetype in crate::archetype::ArchetypeIter::new(binding.storage) {
            tables[usize::from(archetype.id().table)].bind_variant(
                &self.data_state,
                &self.filter_state,
                archetype,
                &binding,
            )?;
        }
        let first = tables
            .iter()
            .position(|table| !matches!(table, QueryTable::Excluded));
        let (first_table, tables) = if let Some(first) = first {
            let last = tables
                .iter()
                .rposition(|table| !matches!(table, QueryTable::Excluded))
                .unwrap();
            (
                pi_ecs_types::entity::TableId(u16::try_from(first).expect("已登记 Table 编号")),
                tables.drain(first..=last).collect(),
            )
        } else {
            (pi_ecs_types::entity::TableId(0), Box::new([]) as Box<[_]>)
        };
        self.cache = WorldQueryCache {
            first_table,
            tables,
        };
        Ok(())
    }
}

impl<Q: QueryData, F: QueryFilter> QueryState<Q, F> {
    pub(crate) unsafe fn fetch_one<'w>(
        state: &Self,
        access: &crate::query_fetch::FetchAccess<'w>,
        entity: Entity,
    ) -> Result<Q::Item<'w, 'w>, EcsError> {
        use crate::query_fetch::QueryFetch;
        // SAFETY: caller maintains the original authorization for this result.
        let (target, mut fetch) = unsafe { Self::prepare_cached_target(state, access, entity)? };
        Ok(unsafe { fetch.fetch_at(&target) })
    }

    pub(crate) unsafe fn prepare_cached_target<'w>(
        state: &Self,
        access: &crate::query_fetch::FetchAccess<'w>,
        entity: Entity,
    ) -> Result<(crate::query_fetch::FetchEntity<'static>, Q::Fetch<'w>), EcsError> {
        unsafe { Self::prepare_optional_cached_target(state, access, entity) }?
            .ok_or_else(|| unmatched_entity(entity))
    }

    pub(crate) unsafe fn prepare_projected_target<
        'w,
        D: QueryData<State = Q::State, FetchState = Q::FetchState>,
    >(
        state: &Self,
        access: &crate::query_fetch::FetchAccess<'w>,
        entity: Entity,
    ) -> Result<(crate::query_fetch::FetchEntity<'static>, D::Fetch<'w>), EcsError> {
        unsafe { Self::prepare_optional_projected_target::<D>(state, access, entity) }?
            .ok_or_else(|| unmatched_entity(entity))
    }

    pub(crate) unsafe fn prepare_optional_cached_target<'w>(
        state: &Self,
        access: &crate::query_fetch::FetchAccess<'w>,
        entity: Entity,
    ) -> Result<Option<(crate::query_fetch::FetchEntity<'static>, Q::Fetch<'w>)>, EcsError> {
        unsafe { Self::prepare_optional_projected_target::<Q>(state, access, entity) }
    }

    unsafe fn prepare_optional_projected_target<
        'w,
        D: QueryData<State = Q::State, FetchState = Q::FetchState>,
    >(
        state: &Self,
        access: &crate::query_fetch::FetchAccess<'w>,
        entity: Entity,
    ) -> Result<Option<(crate::query_fetch::FetchEntity<'static>, D::Fetch<'w>)>, EcsError> {
        use crate::query_fetch::{FilterFetch, QueryFetch};
        let target = point_target(access, entity)?;
        let Some((scope, entry)) = state.point_plan(target.location().archetype()) else {
            return Ok(None);
        };
        // SAFETY: the target and both plans share the original authorization. Drop the
        // dynamic filter before preparing a potentially writable data fetch.
        let matched = unsafe {
            F::prepare(access, scope, &state.filter_state, &entry.filter)?.matches(&target)
        };
        if !matched {
            return Ok(None);
        }
        let data = unsafe { D::Fetch::prepare(access, scope, &state.data_state, &entry.data)? };
        Ok(Some((target, data)))
    }

    pub(crate) fn point_plan(
        &self,
        archetype: pi_ecs_types::entity::ArchetypeId,
    ) -> Option<(crate::query_fetch::FetchScope, &super::QueryArchetype<Q, F>)> {
        use crate::{query::QueryTable, query_fetch::FetchScope};
        let table = usize::from(archetype.table)
            .checked_sub(usize::from(self.cache.first_table))
            .and_then(|offset| self.cache.tables.get(offset))?;
        Some(match table {
            QueryTable::Excluded => return None,
            QueryTable::Uniform { fetch } => (
                FetchScope::Table {
                    table: archetype.table,
                },
                fetch,
            ),
            QueryTable::Variants { map, entries } => {
                let index = map.get(usize::from(archetype.variant)).copied().flatten()?;
                (FetchScope::Archetype { archetype }, &entries[index].1)
            }
        })
    }
}

fn point_target(
    access: &crate::query_fetch::FetchAccess<'_>,
    entity: Entity,
) -> Result<crate::query_fetch::FetchEntity<'static>, EcsError> {
    // SAFETY: the authorization keeps metadata from the same World alive.
    let entities = unsafe { &*std::ptr::addr_of!((*access.world.pointer.as_ptr()).entities) };
    let location = entities
        .locate(entity)
        .ok_or_else(|| missing_entity(entity))?;
    Ok(crate::query_fetch::FetchEntity::located(entity, location))
}

impl<'w, Q: QueryData, F: QueryFilter> super::QueryLookupCursor<'w, Q, F> {
    /// 点查当前实体；未发布或过滤不匹配时返回与 Query::get 相同的错误。
    pub fn get(&mut self, entity: Entity) -> Result<super::ReadOnlyItem<'w, 'w, Q>, EcsError> {
        use crate::query_fetch::{FetchScope, FilterFetch, QueryFetch};
        let target = point_target(&self.access, entity)?;
        let archetype = target.location().archetype();
        let hit = self
            .current
            .as_ref()
            .is_some_and(|cached| match cached.scope {
                FetchScope::Table { table } => table == archetype.table,
                FetchScope::Archetype { archetype: bound } => bound == archetype,
            });
        if !hit {
            let (scope, plan) = self
                .state
                .point_plan(archetype)
                .ok_or_else(|| unmatched_entity(entity))?;
            // SAFETY: the query keeps its authorization and frozen plan alive for 'w.
            let filter =
                unsafe { F::prepare(&self.access, scope, &self.state.filter_state, &plan.filter)? };
            self.current = Some(super::LookupScope {
                scope,
                plan,
                filter,
                data: None,
            });
        }
        let cached = self.current.as_mut().expect("matched scope was prepared");
        // SAFETY: every lookup revalidates the full key and the prepared scope. The read-only
        // descriptor permits overlapping shared results and fetch does not own returned data.
        unsafe {
            if !cached.filter.matches(&target) {
                return Err(unmatched_entity(entity));
            }
            if cached.data.is_none() {
                cached.data = Some(<Q::ReadOnly as QueryData>::Fetch::prepare(
                    &self.access,
                    cached.scope,
                    &self.state.data_state,
                    &cached.plan.data,
                )?);
            }
            Ok(cached.data.as_mut().unwrap().fetch_at(&target))
        }
    }
}

impl<Q: QueryData, F: QueryFilter> super::QueryTable<Q, F> {
    pub(super) fn bind_table_inner(
        _data: &Q::State,
        _filter: &F::State,
        _layout: &pi_ecs_storage::table::TableLayout,
        _binding: &crate::query_fetch::FetchBinding<'_>,
    ) -> Result<Self, EcsError> {
        use crate::query::{FetchStateResult::*, QueryArchetype};
        let scope = crate::query_fetch::FetchScope::Table {
            table: _layout.id(),
        };
        let data = Q::init_fetch_state(_data, scope, _binding)?;
        let filter = F::init_fetch_state(_filter, scope, _binding)?;
        Ok(match (data, filter) {
            (NotMatched, _) | (_, NotMatched) => Self::Excluded,
            (Ready(data), Ready(filter)) => Self::Uniform {
                fetch: QueryArchetype { data, filter },
            },
            _ => Self::Variants {
                map: Vec::new(),
                entries: Vec::new(),
            },
        })
    }
}

impl<Q: QueryData, F: QueryFilter> super::QueryTable<Q, F> {
    pub(super) fn bind_variant_inner(
        &mut self,
        _data: &Q::State,
        _filter: &F::State,
        _archetype: &crate::archetype::Archetype,
        _binding: &crate::query_fetch::FetchBinding<'_>,
    ) -> Result<(), EcsError> {
        use crate::query::{FetchStateResult::*, QueryArchetype};
        let Self::Variants { map, entries } = self else {
            return Ok(());
        };
        let variant = _archetype.id().variant;
        match usize::from(variant).cmp(&map.len()) {
            std::cmp::Ordering::Less => return Ok(()),
            std::cmp::Ordering::Greater => return Err(query_error("查询变体后缀不连续")),
            std::cmp::Ordering::Equal => {}
        }
        let scope = crate::query_fetch::FetchScope::new(_archetype);
        let data = Q::init_fetch_state(_data, scope, _binding)?;
        let filter = F::init_fetch_state(_filter, scope, _binding)?;
        match (data, filter) {
            (NeedsVariants, _) | (_, NeedsVariants) => {
                return Err(query_error("具体原型返回了表级变体请求"));
            }
            (Ready(data), Ready(filter)) => {
                entries
                    .try_reserve(1)
                    .map_err(|_| query_error("无法准备查询变体条目"))?;
                map.try_reserve(1)
                    .map_err(|_| query_error("无法准备查询变体索引"))?;
                let index = entries.len();
                entries.push((variant, QueryArchetype { data, filter }));
                map.push(Some(index));
            }
            _ => map.push(None),
        }
        Ok(())
    }
}

impl<Q: QueryData, F: QueryFilter> Query<'_, Q, F> {
    pub(super) fn get_shell_inner(
        &self,
        entity: Entity,
    ) -> Result<ReadOnlyItem<'_, '_, Q>, EcsError> {
        self.binding.get(entity)
    }

    pub(super) fn lookup_cursor_shell_inner(
        &self,
    ) -> Result<QueryLookupCursor<'_, Q, F>, EcsError> {
        let access = self.binding.read_access()?;
        Ok(QueryLookupCursor {
            access,
            state: self.binding.state,
            current: None,
        })
    }

    pub(super) fn get_mut_shell_inner(
        &mut self,
        entity: Entity,
    ) -> Result<Q::Item<'_, '_>, EcsError> {
        self.binding.get_mut(entity)
    }

    pub(super) fn get_many_shell_inner<const N: usize>(
        &self,
        entities: [Entity; N],
    ) -> Result<[ReadOnlyItem<'_, '_, Q>; N], BatchQueryError> {
        self.binding.get_many(entities)
    }

    pub(super) fn get_many_mut_shell_inner<const N: usize>(
        &mut self,
        entities: [Entity; N],
    ) -> Result<[Q::Item<'_, '_>; N], BatchQueryError> {
        self.binding.get_many_mut(entities)
    }
}
