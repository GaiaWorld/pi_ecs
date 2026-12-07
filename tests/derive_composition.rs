//! Downstream compiler checks (run with rustdoc; Cargo does not doc-test integration targets).
//!
//! A named parameter has exactly one unbounded lifetime.
//! ```compile_fail
//! use pi_ecs::{prelude::SystemParam, schedule::local::Local};
//! #[derive(SystemParam)]
//! struct TooMany<'a, 'b> { a: Local<'a, u32>, b: Local<'b, u32> }
//! ```
//!
//! A descriptor with a different runtime item cannot be a direct field.
//! ```compile_fail,E0271
//! use pi_ecs::{prelude::SystemParam, schedule::{local::Local, param_composition::ParamSet}};
//! #[derive(SystemParam)]
//! struct WrongItem<'w> { set: ParamSet<(Local<'w, u32>, Local<'w, u32>)> }
//! fn require_param<P: SystemParam>() {}
//! require_param::<WrongItem<'static>>();
//! ```
//!
//! The path override is only valid on the container.
//! ```compile_fail
//! use pi_ecs::prelude::QueryFilter;
//! #[derive(QueryFilter)]
//! struct Misplaced(#[query_filter(crate = pi_ecs::core)] ());
//! ```
//!
//! ```compile_fail
//! use pi_ecs::{prelude::SystemParam, schedule::local::Local};
//! #[derive(SystemParam)]
//! struct Misplaced<'w, #[system_param(crate = pi_ecs::schedule)] const N: usize> {
//!     local: Local<'w, [u8; N]>,
//! }
//! ```
//!
//! CommandRead comes from its own crate, so this rustdoc case takes that extra dependency.
//! ```
//! use pi_ecs::{prelude::*, schedule::{
//!     executor::{ExecutionMode, Executor}, stage::StageSystemBound,
//!     system::SystemId, system_builder::SystemBuilder,
//! }};
//! use pi_ecs_command::command::{CommandCapacity, CommandRead};
//!
//! fn scheduled(system: impl StageSystemBound + 'static) -> Schedule {
//!     let mut schedule = Schedule::new();
//!     let executor = schedule.add_executor(Executor::new(ExecutionMode::Serial).unwrap()).unwrap();
//!     let mut stage = SystemStage::new(StageId(1), executor);
//!     stage.add_system(system).unwrap();
//!     schedule.add_stage(stage).unwrap();
//!     schedule
//! }
//!
//! #[derive(SystemParam)]
//! struct Inbox<'w> { receiver: CommandRead<'w, u32> }
//! #[derive(SystemParam)]
//! struct Duplicate<'w> { first: Inbox<'w>, second: Inbox<'w> }
//!
//! let mut world = World::new().unwrap();
//! world.register_command::<u32>(CommandCapacity::Unbounded).unwrap();
//! world.finish_registration().unwrap();
//! assert!(world.command_sender().unwrap().send(37u32).is_ok());
//! let mut duplicate = scheduled(SystemBuilder::new(|params: Duplicate<'_>| {
//!     let _ = (params.first, params.second);
//!     panic!("duplicate receiver must fail before the function runs");
//! }).build(SystemId(1)).unwrap());
//! assert!(duplicate.run(&mut world).is_err());
//! duplicate.unregister(&mut world).unwrap();
//!
//! fn consume(mut inbox: Inbox<'_>) {
//!     let mut messages = inbox.receiver.read().unwrap();
//!     assert_eq!(messages.next(), Some(37));
//!     assert_eq!(messages.next(), None);
//! }
//! let mut consumer = scheduled(SystemBuilder::new(consume).build(SystemId(2)).unwrap());
//! consumer.run(&mut world).unwrap();
//! assert!(world.command_receiver::<u32>().is_err());
//! consumer.unregister(&mut world).unwrap();
//! assert!(world.command_receiver::<u32>().is_ok());
//! world.close().unwrap();
//! ```

use pi_ecs::{
    core::{
        query::{FetchStateResult, QueryFilterDeclaration},
        query_fetch::{FetchAccess, FetchBinding, FetchEntity, FetchScope, FilterFetch},
        query_filter::{Changed, Or, With, Without},
    },
    entity::{slot_index, AllocationDomain},
    prelude::*,
    schedule::{
        executor::{ExecutionMode, Executor},
        local::{Local, LocalConfig},
        param_composition::{ParamSet, ParamSetItem},
        resource_param::{Res, ResMut},
        stage::StageSystemBound,
        system::{SystemFunction, SystemId},
        system_builder::SystemBuilder,
    },
};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

fn scheduled(system: impl StageSystemBound + 'static) -> Schedule {
    let mut schedule = Schedule::new();
    let executor = schedule
        .add_executor(Executor::new(ExecutionMode::Serial).unwrap())
        .unwrap();
    let mut stage = SystemStage::new(StageId(1), executor);
    stage.add_system(system).unwrap();
    schedule.add_stage(stage).unwrap();
    schedule
}

#[derive(Component)]
struct Score(u32);
#[derive(Component)]
struct Moving;
#[derive(Component)]
struct Marked;
#[derive(Component)]
struct Paused;

struct ScoreChanged;
struct ScoreChangedState(<Changed<Score> as QueryFilter>::State);
type Change = Changed<Score>;
struct ScoreChangedFetch<'w>(<Change as QueryFilter>::Fetch<'w>);

// SAFETY: narrowing matches by entity identity does not read any additional slots.
unsafe impl FilterFetch<'_> for ScoreChangedFetch<'_> {
    unsafe fn matches(&mut self, entity: &FetchEntity<'_>) -> bool {
        slot_index(&entity.entity()) % 2 == 0 && unsafe { self.0.matches(entity) }
    }
}

// SAFETY: this wrapper preserves the built-in change filter's plan and access.
unsafe impl QueryFilter for ScoreChanged {
    const IS_ARCHETYPAL: bool = Change::IS_ARCHETYPAL;
    type State = ScoreChangedState;
    type FetchState = <Change as QueryFilter>::FetchState;
    type Fetch<'w> = ScoreChangedFetch<'w>;

    fn init_state(world: &World) -> Result<Self::State, EcsError> {
        Change::init_state(world).map(ScoreChangedState)
    }

    fn init_fetch_state(
        state: &Self::State,
        scope: FetchScope,
        binding: &FetchBinding<'_>,
    ) -> Result<FetchStateResult<Self::FetchState>, EcsError> {
        Change::init_fetch_state(&state.0, scope, binding)
    }

    fn declare_access(state: &Self::State) -> Result<QueryFilterDeclaration, EcsError> {
        Change::declare_access(&state.0)
    }

    unsafe fn prepare<'w>(
        access: &FetchAccess<'w>,
        scope: FetchScope,
        state: &Self::State,
        fetch: &Self::FetchState,
    ) -> Result<Self::Fetch<'w>, EcsError> {
        unsafe { Change::prepare(access, scope, &state.0, fetch) }.map(ScoreChangedFetch)
    }
}

#[derive(QueryFilter)]
struct All;

use pi_ecs::core as query_api;

#[derive(QueryFilter)]
#[query_filter(crate = query_api)]
struct Active<F>(All, (), (), (), (), (), (), F, Without<Paused>)
where
    F: QueryFilter;

type Eligible = Or<(With<Moving>, With<Marked>)>;
type ActiveScore = Active<(Eligible, ScoreChanged)>;
type TupleScore = (Eligible, ScoreChanged, Without<Paused>);
type BuiltInScore = (Eligible, Change, Without<Paused>);

#[test]
fn named_filter_matches_the_tuple_across_change_windows() {
    let mut world = World::new().unwrap();
    world
        .register_component::<Score>(StoragePolicy::IndependentOnly)
        .unwrap();
    world
        .register_component::<Moving>(StoragePolicy::IndependentOnly)
        .unwrap();
    world
        .register_component::<Marked>(StoragePolicy::IndependentOnly)
        .unwrap();
    world
        .register_component::<Paused>(StoragePolicy::IndependentOnly)
        .unwrap();
    world.finish_registration().unwrap();
    let (moving, marked) = world
        .entity_scope(|scope| {
            let domain = AllocationDomain(0);
            let moving = scope
                .insert(domain, (ComponentValue(Score(1)), ComponentValue(Moving)))?
                .forget();
            let marked = scope
                .insert(domain, (ComponentValue(Score(2)), ComponentValue(Marked)))?
                .forget();
            scope
                .insert(
                    domain,
                    (
                        ComponentValue(Score(3)),
                        ComponentValue(Moving),
                        ComponentValue(Paused),
                    ),
                )?
                .forget();
            scope.insert(domain, ComponentValue(Score(4)))?.forget();
            Ok((moving, marked))
        })
        .unwrap();
    assert_ne!(slot_index(&moving) % 2, slot_index(&marked) % 2);
    let (accepted, initial) = if slot_index(&moving) % 2 == 0 {
        (moving, 1)
    } else {
        (marked, 2)
    };
    let seen = Rc::new(RefCell::new(Vec::new()));
    let output = Rc::clone(&seen);
    let mut schedule = scheduled(
        SystemBuilder::new(
            move |named: Query<'_, &'static Score, ActiveScore>,
                  tuple: Query<'_, &'static Score, TupleScore>,
                  built_in: Query<'_, &'static Score, BuiltInScore>| {
                let mut actual: Vec<_> = named.iter().unwrap().map(|score| score.0).collect();
                let mut expected: Vec<_> = tuple.iter().unwrap().map(|score| score.0).collect();
                actual.sort_unstable();
                expected.sort_unstable();
                assert_eq!(actual, expected);
                let mut changed: Vec<_> = built_in.iter().unwrap().map(|score| score.0).collect();
                changed.sort_unstable();
                output.borrow_mut().push((actual, changed));
            },
        )
        .build(SystemId(1))
        .unwrap(),
    );
    schedule.run(&mut world).unwrap();
    schedule.run(&mut world).unwrap();
    world
        .entity_scope(|scope| {
            scope.query::<&mut Score>(accepted)?.0 = 9;
            Ok(())
        })
        .unwrap();
    schedule.run(&mut world).unwrap();
    assert_eq!(
        *seen.borrow(),
        [
            (vec![initial], vec![1, 2]),
            (vec![], vec![]),
            (vec![9], vec![9])
        ],
    );
    schedule.unregister(&mut world).unwrap();
    world.close().unwrap();
}

use pi_ecs::schedule as schedule_api;

#[derive(SystemParam)]
#[system_param(crate = schedule_api)]
struct Inner<'w> {
    input: Res<'w, u32>,
    count: Local<'w, u32>,
}

#[derive(SystemParam)]
struct Step<'w> {
    inner: Inner<'w>,
    output: ResMut<'w, u64>,
}

fn step(mut step: Step<'_>) {
    *step.inner.count += *step.inner.input;
    *step.output = u64::from(*step.inner.count);
}

#[test]
fn ordinary_function_runs_nested_params_with_explicit_field_config() {
    let mut world = World::new().unwrap();
    world.register_resource::<u32>().unwrap();
    world.register_resource::<u64>().unwrap();
    world.finish_registration().unwrap();
    world.insert_resource(3u32).unwrap();
    world.insert_resource(0u64).unwrap();
    let mut schedule = scheduled(
        SystemBuilder::with_config(step, ((((), LocalConfig::new(10)), ()),))
            .build(SystemId(1))
            .unwrap(),
    );
    for expected in [13, 16] {
        schedule.run(&mut world).unwrap();
        assert_eq!(
            world
                .read_scope(|pin| pin.resource::<u64>().copied())
                .unwrap(),
            Some(expected)
        );
    }
    schedule.unregister(&mut world).unwrap();
    world.close().unwrap();
}

#[test]
fn derived_parameter_can_run_alongside_a_param_set() {
    type Slot = ResMut<'static, u64>;
    struct Run;
    impl SystemFunction<()> for Run {
        type Param = (Inner<'static>, ParamSet<(Slot, Slot)>);

        fn call<'r>(
            &mut self,
            (mut inner, mut set): (Inner<'r>, ParamSetItem<'r, 'r, Slot, Slot>),
        ) {
            *inner.count += *inner.input;
            *set.p0() += u64::from(*inner.count);
            *set.p1() *= 2;
        }
    }
    let mut world = World::new().unwrap();
    world.register_resource::<u32>().unwrap();
    world.register_resource::<u64>().unwrap();
    world.finish_registration().unwrap();
    world.insert_resource(3u32).unwrap();
    world.insert_resource(2u64).unwrap();
    let mut schedule = scheduled(SystemBuilder::new(Run).build(SystemId(1)).unwrap());
    schedule.run(&mut world).unwrap();
    assert_eq!(
        world
            .read_scope(|pin| pin.resource::<u64>().copied())
            .unwrap(),
        Some(10)
    );
    schedule.unregister(&mut world).unwrap();
    world.close().unwrap();
}

#[derive(SystemParam)]
struct Conflict<'w> {
    first: ResMut<'w, u32>,
    second: ResMut<'w, u32>,
}

#[test]
fn a_conflicting_named_parameter_never_reaches_the_function() {
    let mut world = World::new().unwrap();
    world.register_resource::<u32>().unwrap();
    world.finish_registration().unwrap();
    world.insert_resource(7u32).unwrap();
    let called = Rc::new(Cell::new(false));
    let marker = Rc::clone(&called);
    let mut schedule = scheduled(
        SystemBuilder::new(move |mut params: Conflict<'_>| {
            marker.set(true);
            *params.first += *params.second;
        })
        .build(SystemId(1))
        .unwrap(),
    );
    assert!(schedule.run(&mut world).is_err());
    assert!(!called.get());
    assert!(!world.is_stopped());
    assert_eq!(
        world
            .read_scope(|pin| pin.resource::<u32>().copied())
            .unwrap(),
        Some(7)
    );
    schedule.unregister(&mut world).unwrap();
    world.close().unwrap();
}

#[test]
fn named_alter_publishes_once() {
    use pi_ecs::{core::query::NoFilter, schedule::notification_reader::AddedReader};

    #[derive(SystemParam)]
    struct Edit<'w> {
        alter: QueryAlter<'w, Entity, NoFilter, ComponentValue<Score>>,
    }

    let mut world = World::new().unwrap();
    world
        .register_component::<Score>(StoragePolicy::IndependentOnly)
        .unwrap();
    world.finish_registration().unwrap();
    let entity = world
        .entity_scope(|scope| Ok(scope.insert(AllocationDomain(0), ())?.forget()))
        .unwrap();
    let seen = Rc::new(RefCell::new(Vec::new()));
    let output = Rc::clone(&seen);
    let mut observer = scheduled(
        SystemBuilder::new(move |mut added: AddedReader<'_, Score>| {
            output.borrow_mut().push(added.read().unwrap().count());
        })
        .build(SystemId(2))
        .unwrap(),
    );
    observer.run(&mut world).unwrap();
    let mut edit = scheduled(
        SystemBuilder::new(move |mut params: Edit<'_>| {
            params
                .alter
                .alter(entity, ComponentValue(Score(37)))
                .unwrap();
            assert!(params.alter.get_mut(entity).is_err());
        })
        .build(SystemId(3))
        .unwrap(),
    );
    edit.run(&mut world).unwrap();
    observer.run(&mut world).unwrap();
    assert_eq!(*seen.borrow(), [0, 1]);
    assert_eq!(
        world
            .read_scope(|pin| pin.get::<Score>(entity).unwrap().0)
            .unwrap(),
        37
    );
    edit.unregister(&mut world).unwrap();
    observer.unregister(&mut world).unwrap();
    world.close().unwrap();
}

mod settlement {
    use super::*;
    use pi_ecs::{
        core::{
            access::{AccessTree, OrderingAccess, OrderingArchetypes},
            world::WorldRef,
        },
        error::{classified_error, prelude::ErrorInspectExt, ErrorKind},
        schedule::{
            param_composition::ParamAccess, system::SystemRunContext,
            system_param::ParamRegistration,
        },
    };

    struct Diagnostic<const N: u8>;

    // SAFETY: this test param has no access, borrows, pending work or registrations.
    unsafe impl<const N: u8> SystemParam for Diagnostic<N> {
        type Config = ();
        type State = ();
        type Pending = ();
        type Item<'r> = Self;

        fn initialize(_: (), _: &mut ParamRegistration<'_>) -> Result<(), EcsError> {
            if N == 0 {
                return Err(classified_error(
                    ErrorKind::NotFound,
                    "initialization sentinel",
                ));
            }
            Ok(())
        }

        fn prepare(_: &mut (), _: WorldRef<'_>) -> Result<ParamAccess, EcsError> {
            Ok(ParamAccess::Together(Vec::new()))
        }

        fn declaration(_: &(), _: WorldRef<'_>) -> Result<AccessTree, EcsError> {
            Ok(AccessTree::Together(Vec::new()))
        }

        fn ordering_access(
            _: &(),
            _: &OrderingArchetypes,
        ) -> Result<Vec<OrderingAccess>, EcsError> {
            Ok(Vec::new())
        }

        fn begin(_: &mut ()) {}

        unsafe fn fetch<'r>(_: &'r mut (), _: &'r mut (), _: SystemRunContext<'r>) -> Self {
            Self
        }

        fn finish(_: &mut (), _: (), _: &SystemRunContext<'_>) {}

        fn unregister(_: (), _: &mut ParamRegistration<'_>) -> Result<(), EcsError> {
            Err(classified_error(
                ErrorKind::InvalidInput,
                format!("settlement sentinel {N}"),
            ))
        }
    }

    fn assert_diagnostic(error: EcsError, kind: ErrorKind, message: &str) {
        assert_eq!(error.current_kind(), &kind);
        assert!(format!("{error:?}").contains(message), "{error:?}");
    }

    #[derive(SystemParam)]
    #[allow(dead_code)]
    struct FailingInit<'w> {
        cleanup: Diagnostic<1>,
        tracked: Query<'w, Entity, Changed<Score>>,
        reject: Diagnostic<0>,
    }

    #[derive(SystemParam)]
    #[allow(dead_code)]
    struct FailingUnregister<'w> {
        first: Diagnostic<1>,
        second: Diagnostic<2>,
        tracked: Query<'w, Entity, Changed<Score>>,
    }

    fn world_with_score() -> World {
        let mut world = World::new().unwrap();
        world
            .register_component::<Score>(StoragePolicy::IndependentOnly)
            .unwrap();
        world.finish_registration().unwrap();
        world
            .entity_scope(|scope| {
                scope
                    .insert(AllocationDomain(0), ComponentValue(Score(1)))?
                    .forget();
                Ok(())
            })
            .unwrap();
        world
    }

    fn assert_tracking_can_be_reenabled(world: &mut World) {
        use pi_ecs::core::query::QueryState;
        world.apply_tracking().unwrap();
        let before = world.read_change_tick();
        let mut probe = QueryState::<Entity, Changed<Score>>::new(world).unwrap();
        world.apply_tracking().unwrap();
        assert!(
            world.read_change_tick() > before,
            "the probe must reenable tracking"
        );
        probe.unregister_tracking(world).unwrap();
    }

    #[test]
    fn init_failure_preserves_original_diagnostic_and_clears_tracking() {
        let mut world = world_with_score();
        let mut schedule = scheduled(
            SystemBuilder::new(|params: FailingInit<'_>| {
                let FailingInit {
                    cleanup: _,
                    tracked: _,
                    reject: _,
                } = params;
                panic!("initialization failed before fetch");
            })
            .build(SystemId(1))
            .unwrap(),
        );
        assert_diagnostic(
            schedule.run(&mut world).unwrap_err(),
            ErrorKind::NotFound,
            "initialization sentinel",
        );
        assert!(!world.is_stopped());
        assert_tracking_can_be_reenabled(&mut world);
        schedule.unregister(&mut world).unwrap();
        world.close().unwrap();
    }

    #[test]
    fn unregister_keeps_first_diagnostic_and_clears_later_tracking() {
        let mut world = world_with_score();
        let mut schedule = scheduled(
            SystemBuilder::new(|params: FailingUnregister<'_>| {
                let FailingUnregister {
                    first: _,
                    tracked,
                    second: _,
                } = params;
                assert_eq!(tracked.iter().unwrap().count(), 1);
            })
            .build(SystemId(1))
            .unwrap(),
        );
        schedule.run(&mut world).unwrap();
        assert_diagnostic(
            schedule.unregister(&mut world).unwrap_err(),
            ErrorKind::InvalidInput,
            "settlement sentinel 1",
        );
        assert_tracking_can_be_reenabled(&mut world);
        world.close().unwrap();
    }
}

mod hygiene {
    #![allow(non_upper_case_globals, non_camel_case_types)]

    use super::*;

    type FnPtr = for<'__ecs_run> fn(&'__ecs_run ()) -> usize;
    type N = u32;

    #[derive(QueryFilter)]
    struct FilterNames<bool, const N: usize>(bool);

    #[derive(SystemParam)]
    struct ParamNames<'w, const N: usize> {
        values: Local<'w, [u8; N]>,
    }

    #[test]
    fn primitive_and_const_arguments_resolve_in_the_right_namespace() {
        fn filter<F: QueryFilter>() -> bool {
            F::IS_ARCHETYPAL
        }
        assert!(filter::<FilterNames<(), 3>>());

        fn run(params: ParamNames<'_, 3>) {
            assert_eq!(*params.values, [2; 3]);
        }
        let mut world = World::new().unwrap();
        world.finish_registration().unwrap();
        let mut schedule = scheduled(
            SystemBuilder::with_config(run, ((LocalConfig::new([2; 3]),),))
                .build(SystemId(1))
                .unwrap(),
        );
        schedule.run(&mut world).unwrap();
        schedule.unregister(&mut world).unwrap();
        world.close().unwrap();
        let _: N = 0;
    }

    #[derive(SystemParam)]
    struct Names<
        '__ecs_run_,
        Result,
        Vec,
        const state: usize,
        const r#__ecs_state: usize,
        const __ecs_field_0: usize,
    >
    where
        Result: Send + 'static,
        Vec: Send + 'static,
    {
        fixed: Local<'__ecs_run_, (for<'__ecs_run> fn(&'__ecs_run ()) -> usize, [u8; state])>,
        values: Local<'__ecs_run_, (Result, Vec, [u8; __ecs_state], [u8; __ecs_field_0])>,
    }

    #[test]
    fn caller_names_and_nested_lifetime_binders_are_hygienic() {
        fn score(_: &()) -> usize {
            42
        }
        fn run(mut names: Names<'_, u16, u64, 1, 2, 3>) {
            assert_eq!((names.fixed.0)(&()), 42);
            assert_eq!(names.fixed.1, [1]);
            assert_eq!(*names.values, (2, 3, [4; 2], [5; 3]));
            names.values.0 += 1;
        }
        let mut world = World::new().unwrap();
        world.finish_registration().unwrap();
        let mut schedule = scheduled(
            SystemBuilder::with_config(
                run,
                ((
                    LocalConfig::new((score as FnPtr, [1])),
                    LocalConfig::new((2, 3, [4; 2], [5; 3])),
                ),),
            )
            .build(SystemId(1))
            .unwrap(),
        );
        schedule.run(&mut world).unwrap();
        schedule.unregister(&mut world).unwrap();
        world.close().unwrap();
    }
}
