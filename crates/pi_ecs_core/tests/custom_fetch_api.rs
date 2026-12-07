//! 外部 crate 视角的声明验收；不执行设计失败桩。

#[allow(dead_code)]
fn independent_tick_install_protocol(
    storage: &mut pi_ecs_storage::storage::WorldStorage,
    component: pi_ecs_core::component::ComponentId,
    entity: pi_ecs_types::entity::Entity,
    value: pi_ecs_storage::ptr::OwningPtr<'_>,
    ticks: pi_ecs_types::change_detection::ComponentTicks,
) -> Result<(), EcsError> {
    storage.prepare_independent_tracked(component, entity)?;
    storage.insert_independent_tracked(component, entity, value, ticks);
    let _snapshot = storage.independent_ticks(component, entity);
    Ok(())
}
use pi_ecs_core::{
    component::{Component, PlainAccess},
    query::{QueryData, ReadOnlyQueryData},
    query_fetch::{FetchAccess, FetchEntity, FetchScope, QueryFetch},
    world::World,
};
use pi_ecs_types::error::EcsError;

struct Position;
// 外部 core crate 能取得迭代所需物理成员，不读取私有字段；仅编译，不运行桩。
#[allow(dead_code)]
fn storage_members(
    storage: &pi_ecs_storage::storage::WorldStorage,
    id: pi_ecs_types::entity::ArchetypeId,
) -> Result<(), EcsError> {
    for row in 0..storage.published_rows(id.table)? {
        let _ = storage.row_entity(id.table, pi_ecs_storage::table::TableRow::new(row));
    }
    for row in 0..storage.member_len(id)? {
        if let Some(member) = storage.member(id, row) {
            let _ = (member.entity, member.table_row);
        }
    }
    Ok(())
}
#[allow(dead_code)]
fn storage_maintenance(
    storage: &mut pi_ecs_storage::storage::WorldStorage,
    targets: &[pi_ecs_storage::storage::TrackingTarget],
    tick: pi_ecs_core::change_detection::ChangeTick,
) -> Result<(), EcsError> {
    storage.apply_tracking(targets, tick)?;
    for location in storage.compact()? {
        let _ = (
            location.entity,
            location.archetype,
            location.table_row,
            location.archetype_row,
        );
    }
    Ok(())
}
impl Component for Position {
    type Access = PlainAccess;
}

struct CustomPosition;
struct CustomPositionFetch<'w>(FetchAccess<'w>);

// SAFETY: 仅委托 Position 的共享查询描述，取值仅使用受限只读入口。
unsafe impl QueryData for CustomPosition {
    type ReadOnly = Self;
    type Item<'a, 'w> = &'a Position;
    type State = <&'static Position as QueryData>::State;
    type FetchState = <&'static Position as QueryData>::FetchState;
    type Fetch<'w> = CustomPositionFetch<'w>;

    fn init_state(world: &World) -> Result<Self::State, EcsError> {
        <&Position as QueryData>::init_state(world)
    }
    fn init_fetch_state(
        state: &Self::State,
        scope: FetchScope,
        binding: &pi_ecs_core::query_fetch::FetchBinding<'_>,
    ) -> Result<pi_ecs_core::query::FetchStateResult<Self::FetchState>, EcsError> {
        <&Position as QueryData>::init_fetch_state(state, scope, binding)
    }
    fn declare_access(
        state: &Self::State,
    ) -> Result<pi_ecs_core::query::QueryDataDeclaration, EcsError> {
        <&Position as QueryData>::declare_access(state)
    }
}
// SAFETY: 结果和所有真实取值均为共享 Position，不修改 World。
unsafe impl ReadOnlyQueryData for CustomPosition {}
// SAFETY: prepare 沿用框架验证后的原授权，fetch_at 不扩权或生成写引用。
unsafe impl<'w> QueryFetch<'w, CustomPosition> for CustomPositionFetch<'w> {
    unsafe fn prepare(
        access: &FetchAccess<'w>,
        _plan: FetchScope,
        _state: &<CustomPosition as QueryData>::State,
        _fetch_state: &<CustomPosition as QueryData>::FetchState,
    ) -> Result<Self, EcsError> {
        Ok(Self(access.retain()))
    }
    unsafe fn fetch_at<'a>(&mut self, entity: &FetchEntity) -> &'a Position
    where
        'w: 'a,
    {
        // SAFETY: QueryFetch 的调用方保证目标、过滤、共享权限及全结果期无冲突。
        unsafe { self.0.read::<Position>(entity) }.expect("必需组件应已匹配")
    }
}

#[test]
fn external_fetch_can_name_and_use_public_protocol() {
    fn assert_read_only<Q: ReadOnlyQueryData>() {}
    assert_read_only::<CustomPosition>();
}

#[test]
fn entity_scope_point_query_reports_invalid_alias_and_entity_contexts() {
    use pi_ecs_core::{
        bundle::ComponentValue, component::StoragePolicy, query::QueryEntityContext,
    };
    use pi_ecs_types::{
        entity::AllocationDomain,
        error::{ErrorKind, prelude::ErrorInspectExt},
    };
    let mut world = World::new().unwrap();
    world
        .register_component::<Position>(StoragePolicy::IndependentOnly)
        .unwrap();
    world.finish_registration().unwrap();
    let matching = world
        .entity_scope(|scope| {
            Ok(scope
                .insert(AllocationDomain(0), ComponentValue(Position))?
                .forget())
        })
        .unwrap();
    let nonmatching = world
        .entity_scope(|scope| Ok(scope.insert(AllocationDomain(0), ())?.forget()))
        .unwrap();
    let missing = world
        .entity_scope(|scope| Ok(scope.insert(AllocationDomain(0), ())?.entity()))
        .unwrap();
    world.flush_destruction().unwrap();
    let (alias, unmatched, missing_error) = world
        .entity_scope(|write| {
            assert!(write.query::<&Position>(matching).is_ok());
            Ok((
                write
                    .query::<(&mut Position, &Position)>(matching)
                    .err()
                    .unwrap(),
                write.query::<CustomPosition>(nonmatching).err().unwrap(),
                write.query::<CustomPosition>(missing).err().unwrap(),
            ))
        })
        .unwrap();
    assert_eq!(
        [
            alias.current_kind(),
            unmatched.current_kind(),
            missing_error.current_kind()
        ],
        [
            &ErrorKind::InvalidInput,
            &ErrorKind::InvalidInput,
            &ErrorKind::NotFound
        ],
        "error kinds for alias, nonmatching live entity, and missing entity",
    );
    assert!(alias.downcast_ref::<QueryEntityContext>().is_none());
    assert_eq!(
        [
            matches!(unmatched.downcast_ref::<QueryEntityContext>(), Some(QueryEntityContext::NotMatched(entity)) if *entity == nonmatching),
            matches!(missing_error.downcast_ref::<QueryEntityContext>(), Some(QueryEntityContext::NoSuchEntity(entity)) if *entity == missing),
        ],
        [true, true],
        "typed contexts must preserve the exact entity",
    );
    assert!(!world.is_stopped());
    world.close().unwrap();
}

#[test]
fn entity_scope_point_query_updates_a_table_slot_with_a_custom_independent_read() {
    use pi_ecs_core::{bundle::ComponentValue, component::StoragePolicy};
    use pi_ecs_types::entity::AllocationDomain;
    struct Score(u32);
    impl Component for Score {
        type Access = PlainAccess;
    }
    let mut world = World::new().unwrap();
    let score = world
        .register_component::<Score>(StoragePolicy::TableEligible)
        .unwrap();
    world
        .register_component::<Position>(StoragePolicy::IndependentOnly)
        .unwrap();
    world.register_table(&[score]).unwrap();
    world.finish_registration().unwrap();
    let entity = world
        .entity_scope(|scope| {
            Ok(scope
                .insert(
                    AllocationDomain(0),
                    (ComponentValue(Score(11)), ComponentValue(Position)),
                )?
                .forget())
        })
        .unwrap();
    let before = world.read_change_tick();
    world
        .entity_scope(|write| {
            assert!(write.query::<(&mut Score, &Score)>(entity).is_err());
            {
                let (mut score, _position) =
                    write.query::<(&mut Score, CustomPosition)>(entity).unwrap();
                assert_eq!(score.0, 11);
                score.0 += 26;
            }
            assert_eq!(write.query::<&Score>(entity).unwrap().0, 37);
            Ok(())
        })
        .unwrap();
    assert_eq!(world.read_change_tick().get(), before.get() + 1);
    world
        .read_scope(|pin| assert_eq!(pin.get::<Score>(entity).unwrap().0, 37))
        .unwrap();
    world.close().unwrap();
}

#[test]
fn rc_insert_installs_table_and_independent_values_and_reclaims_them() {
    use pi_ecs_core::{bundle::ComponentValue, component::StoragePolicy};
    use pi_ecs_types::entity::AllocationDomain;
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    struct TableValue(u32);
    impl Component for TableValue {
        type Access = PlainAccess;
    }
    struct IndependentValue(Arc<AtomicUsize>);
    impl Component for IndependentValue {
        type Access = PlainAccess;
    }
    impl Drop for IndependentValue {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::Relaxed);
        }
    }
    let drops = Arc::new(AtomicUsize::new(0));
    let mut world = World::new().unwrap();
    let table = world
        .register_component::<TableValue>(StoragePolicy::TableEligible)
        .unwrap();
    world
        .register_component::<IndependentValue>(StoragePolicy::IndependentOnly)
        .unwrap();
    world.register_table(&[table]).unwrap();
    world.finish_registration().unwrap();
    let entity = world
        .entity_scope(|scope| {
            Ok(scope
                .insert(
                    AllocationDomain(0),
                    (
                        ComponentValue(IndependentValue(drops.clone())),
                        ComponentValue(TableValue(317)),
                    ),
                )?
                .entity())
        })
        .unwrap();
    world
        .read_scope(|pin| {
            assert_eq!(pin.get::<TableValue>(entity).unwrap().0, 317);
            assert!(pin.get::<IndependentValue>(entity).is_some());
        })
        .unwrap();
    world.flush_destruction().unwrap();
    assert_eq!(drops.load(Ordering::Relaxed), 1);
    world.close().unwrap();
    assert_eq!(drops.load(Ordering::Relaxed), 1);
}

#[test]
fn uniform_table_scan_crosses_segments_and_skips_retired_rows() {
    use pi_ecs_core::{bundle::ComponentValue, component::StoragePolicy};
    use pi_ecs_types::entity::AllocationDomain;

    struct Value(u32);
    impl Component for Value {
        type Access = PlainAccess;
    }

    let mut world = World::new().unwrap();
    let component = world
        .register_component::<Value>(StoragePolicy::TableEligible)
        .unwrap();
    world.register_table(&[component]).unwrap();
    world.finish_registration().unwrap();
    let entities: Vec<_> = (0..70)
        .map(|n| {
            world
                .entity_scope(|scope| {
                    Ok(scope
                        .insert(AllocationDomain(0), ComponentValue(Value(n)))?
                        .forget())
                })
                .unwrap()
        })
        .collect();
    let retired = [0, 1, 15, 16, 31, 32, 63, 64];
    for row in retired {
        // SAFETY: forget transferred exactly one strong reference per entity.
        assert!(unsafe { world.entity_scope(|scope| scope.delete(entities[row])) }.unwrap());
    }
    world.flush_destruction().unwrap();

    let mut write = world.query_state::<&mut Value>().unwrap();
    world
        .entity_scope(|scope| {
            let mut query = scope.bind_query(&mut write)?;
            let mut values: Vec<_> = query.iter_mut().unwrap().collect();
            assert_eq!(values.len(), 70 - retired.len());
            for value in &mut values {
                value.0 += 100;
            }
            Ok(())
        })
        .unwrap();
    let mut read = world
        .query_state::<(pi_ecs_types::entity::Entity, &Value)>()
        .unwrap();
    let actual: Vec<_> = world
        .entity_scope(|scope| {
            Ok(scope
                .bind_read_query(&mut read)?
                .iter()?
                .map(|(entity, value)| (entity, value.0))
                .collect())
        })
        .unwrap();
    let expected: Vec<_> = entities
        .into_iter()
        .enumerate()
        .filter(|(row, _)| !retired.contains(row))
        .map(|(row, entity)| (entity, row as u32 + 100))
        .collect();
    assert_eq!(actual, expected);
    world.close().unwrap();
}

#[test]
fn rc_partial_insert_cleans_installed_prefix_and_stops_world() {
    use pi_ecs_core::{
        bundle::{Bundle, BundleContext, BundleWriter},
        component::StoragePolicy,
    };
    use pi_ecs_types::entity::AllocationDomain;
    use std::{
        any::TypeId,
        panic::{AssertUnwindSafe, catch_unwind},
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        },
    };
    struct First(Arc<AtomicUsize>);
    impl Component for First {
        type Access = PlainAccess;
    }
    impl Drop for First {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::Relaxed);
        }
    }
    struct Second;
    impl Component for Second {
        type Access = PlainAccess;
    }
    struct Incomplete(First);
    impl Bundle for Incomplete {
        fn component_types() -> Vec<TypeId> {
            vec![TypeId::of::<First>(), TypeId::of::<Second>()]
        }
        fn validate(&self, _: &BundleContext<'_>) -> Result<(), EcsError> {
            Ok(())
        }
        fn write(self, writer: &mut BundleWriter<'_>) {
            writer.write(self.0);
        }
    }
    let drops = Arc::new(AtomicUsize::new(0));
    let mut world = World::new().unwrap();
    let first = world
        .register_component::<First>(StoragePolicy::TableEligible)
        .unwrap();
    world
        .register_component::<Second>(StoragePolicy::IndependentOnly)
        .unwrap();
    world.register_table(&[first]).unwrap();
    world.finish_registration().unwrap();
    let result = catch_unwind(AssertUnwindSafe(|| {
        let _ = world.entity_scope(|scope| {
            Ok(scope
                .insert(AllocationDomain(0), Incomplete(First(drops.clone())))?
                .entity())
        });
    }));
    assert!(result.is_err());
    assert!(world.is_stopped());
    assert_eq!(drops.load(Ordering::Relaxed), 1);
    world.close().unwrap();
    assert_eq!(drops.load(Ordering::Relaxed), 1);
}

#[test]
fn rc_strict_add_installs_nonempty_bundle_and_preserves_identity() {
    use pi_ecs_core::{bundle::ComponentValue, component::StoragePolicy};
    use pi_ecs_types::entity::AllocationDomain;
    struct Added(u64);
    impl Component for Added {
        type Access = PlainAccess;
    }
    struct Retained(String);
    impl Component for Retained {
        type Access = PlainAccess;
    }
    struct Removed;
    impl Component for Removed {
        type Access = PlainAccess;
    }
    let mut world = World::new().unwrap();
    let id = world
        .register_component::<Added>(StoragePolicy::TableEligible)
        .unwrap();
    let retained = world
        .register_component::<Retained>(StoragePolicy::TableEligible)
        .unwrap();
    let removed = world
        .register_component::<Removed>(StoragePolicy::TableEligible)
        .unwrap();
    world.register_table(&[retained, removed]).unwrap();
    world.register_table(&[id, retained]).unwrap();
    world.finish_registration().unwrap();
    let entity = world
        .entity_scope(|scope| {
            Ok(scope
                .insert(
                    AllocationDomain(0),
                    (
                        ComponentValue(Removed),
                        ComponentValue(Retained(String::from("original"))),
                    ),
                )?
                .forget())
        })
        .unwrap();
    world
        .entity_scope(|scope| {
            scope.change_archetype(entity, ComponentValue(Added(317)), &[removed])
        })
        .unwrap();
    world
        .read_scope(|pin| {
            assert_eq!(pin.get::<Added>(entity).unwrap().0, 317);
            assert_eq!(pin.get::<Retained>(entity).unwrap().0, "original");
            assert!(pin.get::<Removed>(entity).is_none());
        })
        .unwrap();
    world.close().unwrap();
}

#[test]
fn rc_alter_installs_once_and_rejects_repeating_the_same_addition() {
    use pi_ecs_core::{alter::AlterState, bundle::ComponentValue, component::StoragePolicy};
    use pi_ecs_types::entity::AllocationDomain;
    struct Value(u64);
    impl Component for Value {
        type Access = PlainAccess;
    }
    let mut world = World::new().unwrap();
    let id = world
        .register_component::<Value>(StoragePolicy::IndependentOnly)
        .unwrap();
    world.finish_registration().unwrap();
    let entity = world
        .entity_scope(|scope| Ok(scope.insert(AllocationDomain(0), ())?.forget()))
        .unwrap();
    let mut state = AlterState::new(&world, &[id], &[]).unwrap();
    world
        .entity_scope(|scope| {
            let mut alter = scope.bind_alter(&mut state)?;
            alter.alter(entity, ComponentValue(Value(317))).unwrap();
            assert!(alter.alter(entity, ComponentValue(Value(99))).is_err());
            Ok(())
        })
        .unwrap();
    world
        .read_scope(|pin| assert_eq!(pin.get::<Value>(entity).unwrap().0, 317))
        .unwrap();
    world.close().unwrap();
}

fn assert_declaration_merges(declaration: &pi_ecs_core::query::QueryAccessDeclaration) {
    let _ = declaration.to_access();
}

#[test]
fn rc_typed_query_binds_external_changed_in_and_and_or() {
    use pi_ecs_core::{
        bundle::ComponentValue,
        component::StoragePolicy,
        query_filter::{Or, With, Without},
    };
    use pi_ecs_types::entity::{AllocationDomain, Entity};
    let mut world = World::new().unwrap();
    world
        .register_component::<Position>(StoragePolicy::IndependentOnly)
        .unwrap();
    world.finish_registration().unwrap();
    let mut and = world
        .query_state_filtered::<(Entity, &Position), (With<Position>, ExternalChanged)>()
        .unwrap();
    let mut or = world
        .query_state_filtered::<(Entity, Option<&Position>), Or<(ExternalChanged, Without<Position>)>>()
        .unwrap();
    world.apply_tracking().unwrap();
    let present = world
        .entity_scope(|scope| {
            Ok(scope
                .insert(AllocationDomain(0), ComponentValue(Position))?
                .forget())
        })
        .unwrap();
    let absent = world
        .entity_scope(|scope| Ok(scope.insert(AllocationDomain(0), ())?.forget()))
        .unwrap();
    let window = pi_ecs_core::change_detection::ChangeWindow {
        last_run: None,
        this_run: world.read_change_tick(),
    };
    world
        .entity_scope(|scope| {
            let query = scope.bind_read_query_with_window(&mut and, window)?;
            assert_eq!(query.get(present).unwrap().0, present);
            assert!(query.get(absent).is_err());
            let mut cursor = query.lookup_cursor().unwrap();
            assert_eq!(cursor.get(present).unwrap().0, present);
            assert!(cursor.get(absent).is_err());
            assert_eq!(cursor.get(present).unwrap().0, present);
            let query = scope.bind_read_query_with_window(&mut or, window)?;
            assert!(query.get(present).unwrap().1.is_some());
            assert!(query.get(absent).unwrap().1.is_none());
            let mut cursor = query.lookup_cursor().unwrap();
            let first = cursor.get(present).unwrap().1.unwrap();
            assert!(cursor.get(absent).unwrap().1.is_none());
            assert!(cursor.get(Entity::default()).is_err());
            assert!(std::ptr::eq(first, cursor.get(present).unwrap().1.unwrap()));
            Ok(())
        })
        .unwrap();
    world.close().unwrap();
}

#[test]
fn mixed_scan_uses_current_table_and_archetype_rows_after_settle() {
    use pi_ecs_core::{bundle::ComponentValue, component::StoragePolicy::*};
    use pi_ecs_types::entity::{AllocationDomain, Entity, EntityLocation};

    struct Shared(u32);
    struct Local(u32);
    struct Independent(u32);
    impl Component for Shared {
        type Access = PlainAccess;
    }
    impl Component for Local {
        type Access = PlainAccess;
    }
    impl Component for Independent {
        type Access = PlainAccess;
    }

    let mut world = World::new().unwrap();
    let shared = world.register_component::<Shared>(TableEligible).unwrap();
    let local = world.register_component::<Local>(TableEligible).unwrap();
    world
        .register_component::<Independent>(IndependentOnly)
        .unwrap();
    world.register_table(&[shared]).unwrap();
    world.finish_registration().unwrap();
    let domain = AllocationDomain(0);
    let first = world
        .entity_scope(|scope| {
            Ok(scope
                .insert(
                    domain,
                    (
                        ComponentValue(Shared(1)),
                        ComponentValue(Local(10)),
                        ComponentValue(Independent(100)),
                    ),
                )?
                .forget())
        })
        .unwrap();
    let base = world
        .entity_scope(|scope| Ok(scope.insert(domain, ComponentValue(Shared(2)))?.forget()))
        .unwrap();
    let last = world
        .entity_scope(|scope| {
            Ok(scope
                .insert(
                    domain,
                    (
                        ComponentValue(Shared(3)),
                        ComponentValue(Local(30)),
                        ComponentValue(Independent(300)),
                    ),
                )?
                .forget())
        })
        .unwrap();
    world
        .entity_scope(|scope| scope.change_archetype(first, (), &[local]))
        .unwrap();
    world.compact_storage().unwrap();

    let mut mixed = world
        .query_state::<(Entity, EntityLocation, &Shared, &Local, &Independent)>()
        .unwrap();
    let window = pi_ecs_core::change_detection::ChangeWindow {
        last_run: None,
        this_run: world.read_change_tick(),
    };
    let expected = world.locate(last).unwrap();
    assert_eq!(expected.archetype_row().index(), 0);
    world
        .entity_scope(|scope| {
            let query = scope.bind_read_query_with_window(&mut mixed, window)?;
            let mut iter = query.iter().unwrap();
            let (entity, location, shared, local, independent) = iter.next().unwrap();
            assert_eq!(
                (entity, location, shared.0, local.0, independent.0),
                (last, expected, 3, 30, 300)
            );
            assert!(iter.next().is_none());
            Ok(())
        })
        .unwrap();
    let mut table = world.query_state::<(Entity, &Shared)>().unwrap();
    world
        .entity_scope(|scope| {
            let query = scope.bind_read_query_with_window(&mut table, window)?;
            let rows: Vec<_> = query
                .iter()
                .unwrap()
                .map(|(entity, shared)| (entity, shared.0))
                .collect();
            assert_eq!(rows, vec![(first, 1), (base, 2), (last, 3)]);
            Ok(())
        })
        .unwrap();
    world.close().unwrap();
}

// 外部过滤器使用不同于内置表达式的长期状态。
struct ExternalChanged;
struct ExternalChangedState(
    <pi_ecs_core::query_filter::Changed<Position> as pi_ecs_core::query::QueryFilter>::State,
);
type ChangedPosition = pi_ecs_core::query_filter::Changed<Position>;
// SAFETY: 所有绑定、声明和判断均委托只读 Changed<Position>，不扩大访问。
unsafe impl pi_ecs_core::query::QueryFilter for ExternalChanged {
    const IS_ARCHETYPAL: bool = false;
    type State = ExternalChangedState;
    type FetchState = <ChangedPosition as pi_ecs_core::query::QueryFilter>::FetchState;
    type Fetch<'a> = <ChangedPosition as pi_ecs_core::query::QueryFilter>::Fetch<'a>;
    fn init_state(world: &World) -> Result<Self::State, EcsError> {
        <ChangedPosition as pi_ecs_core::query::QueryFilter>::init_state(world)
            .map(ExternalChangedState)
    }
    fn declare_access(
        state: &Self::State,
    ) -> Result<pi_ecs_core::query::QueryFilterDeclaration, EcsError> {
        <ChangedPosition as pi_ecs_core::query::QueryFilter>::declare_access(&state.0)
    }
    fn init_fetch_state(
        state: &Self::State,
        scope: FetchScope,
        binding: &pi_ecs_core::query_fetch::FetchBinding<'_>,
    ) -> Result<pi_ecs_core::query::FetchStateResult<Self::FetchState>, EcsError> {
        <ChangedPosition as pi_ecs_core::query::QueryFilter>::init_fetch_state(
            &state.0, scope, binding,
        )
    }
    unsafe fn prepare<'a>(
        access: &FetchAccess<'a>,
        scope: FetchScope,
        state: &Self::State,
        fetch: &Self::FetchState,
    ) -> Result<Self::Fetch<'a>, EcsError> {
        unsafe {
            <ChangedPosition as pi_ecs_core::query::QueryFilter>::prepare(
                access, scope, &state.0, fetch,
            )
        }
    }
}
#[allow(dead_code)]
fn external_filter_composition_protocol(
    and: <(ExternalChanged, ChangedPosition) as pi_ecs_core::query::QueryFilter>::State,
    or: <pi_ecs_core::query_filter::Or<(ExternalChanged, ChangedPosition)> as pi_ecs_core::query::QueryFilter>::State,
    declaration: pi_ecs_core::query::QueryFilterDeclaration,
) {
    let _: pi_ecs_core::query_filter::FilterTupleState<(
        ExternalChangedState,
        <ChangedPosition as pi_ecs_core::query::QueryFilter>::State,
    )> = and;
    let _: pi_ecs_core::query_filter::FilterTupleState<(
        ExternalChangedState,
        <ChangedPosition as pi_ecs_core::query::QueryFilter>::State,
    )> = or;
    let _: Box<[pi_ecs_core::component::ComponentId]> = declaration.tick_reads;
}
