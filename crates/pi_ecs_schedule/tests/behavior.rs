use pi_ecs_core::{bundle::ComponentValue, component::StoragePolicy, query::Query, world::World};
use pi_ecs_schedule::{
    behavior::{
        current_wait_id,
        graph::{AndNode, NodeKind, ParallelNode},
        ActionOutcome, ActionResult, Behavior, BehaviorStage, WakeResult,
    },
    executor::{ExecutionMode, Executor},
    render_stage::RenderStage,
    schedule::Schedule,
    stage::{StageId, SystemStage},
    system::{OwnedInput, PortFunction, PortSignature, SystemId, UnitInput},
    system_builder::SystemBuilder,
};
use pi_ecs_types::entity::{AllocationDomain, Entity};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

#[test]
fn a_shared_wake_system_resumes_each_entity_without_replaying_the_action() {
    let mut world = World::new().unwrap();
    world
        .register_component::<Behavior>(StoragePolicy::IndependentOnly)
        .unwrap();
    world.finish_registration().unwrap();
    let mut schedule = Schedule::new();
    let executor = schedule
        .add_executor(Executor::new(ExecutionMode::Serial).unwrap())
        .unwrap();
    let mut stage = BehaviorStage::new(StageId(1), executor).unwrap();
    let queued = Rc::new(RefCell::new(Vec::<WakeResult>::new()));
    let calls = Rc::new(Cell::new(0));
    let wake_calls = Rc::clone(&calls);
    let responses = Rc::clone(&queued);
    let wake = stage
        .add_wake::<std::vec::IntoIter<WakeResult>, _>(
            SystemBuilder::<_, PortSignature<()>>::new(PortFunction::<_, UnitInput, _>::new(
                move |(), ()| {
                    wake_calls.set(wake_calls.get() + 1);
                    Some(std::mem::take(&mut *responses.borrow_mut()).into_iter())
                },
            ))
            .build(SystemId(2))
            .unwrap(),
        )
        .unwrap();
    let waiting = Rc::new(RefCell::new(Vec::new()));
    let starts = Rc::clone(&waiting);
    let start = stage
        .add_action(
            SystemBuilder::<_, PortSignature<()>>::new(
                PortFunction::<_, OwnedInput<Entity>, _>::new(move |entity, ()| {
                    starts
                        .borrow_mut()
                        .push((entity, current_wait_id().unwrap()));
                    Some(ActionOutcome::Running)
                }),
            )
            .build(SystemId(3))
            .unwrap(),
            Some(wake),
        )
        .unwrap();
    let finished = Rc::new(RefCell::new(Vec::new()));
    let ends = Rc::clone(&finished);
    let finish = stage
        .add_action(
            SystemBuilder::<_, PortSignature<()>>::new(
                PortFunction::<_, OwnedInput<Entity>, _>::new(move |entity, ()| {
                    ends.borrow_mut().push(entity);
                    Some(ActionOutcome::Done(Ok(())))
                }),
            )
            .build(SystemId(4))
            .unwrap(),
            None,
        )
        .unwrap();
    let template = stage
        .add_template(move |build| {
            let root = build.graph().add_node(
                "sequence",
                NodeKind::Base,
                AndNode::<(), ()>::default(),
                None,
            )?;
            build.add_action("start", start, Some(root))?;
            build.add_action("finish", finish, Some(root))?;
            Ok(())
        })
        .unwrap();
    let first = world
        .entity_scope(|scope| {
            Ok(scope
                .insert(AllocationDomain(0), ComponentValue(Behavior::new(template)))?
                .forget())
        })
        .unwrap();
    let second = world
        .entity_scope(|scope| {
            Ok(scope
                .insert(AllocationDomain(0), ComponentValue(Behavior::new(template)))?
                .forget())
        })
        .unwrap();
    schedule.add_stage(stage).unwrap();
    schedule.run(&mut world).unwrap();
    assert_eq!(calls.get(), 0);
    assert_eq!(waiting.borrow().len(), 2);
    let pending = |schedule: &Schedule| {
        schedule
            .stage::<BehaviorStage>(StageId(1))
            .unwrap()
            .pending_count(wake)
    };
    assert_eq!(pending(&schedule), Some(2));
    let get_wait = |entity| {
        waiting
            .borrow()
            .iter()
            .find(|&(e, _)| *e == entity)
            .unwrap()
            .1
    };
    let first_wait = get_wait(first);
    let second_wait = get_wait(second);
    assert_eq!(first_wait.node(), second_wait.node());
    assert_eq!(first_wait.generation(), second_wait.generation());
    assert_ne!(first_wait, second_wait);
    queued.borrow_mut().extend([
        WakeResult {
            entity: first,
            wait: second_wait,
            result: Ok(()),
        },
        WakeResult {
            entity: second,
            wait: second_wait,
            result: Ok(()),
        },
        WakeResult {
            entity: second,
            wait: second_wait,
            result: Ok(()),
        },
    ]);
    schedule.run(&mut world).unwrap();
    assert_eq!(*finished.borrow(), [second]);
    assert_eq!(pending(&schedule), Some(1));
    queued.borrow_mut().push(WakeResult {
        entity: first,
        wait: first_wait,
        result: Ok(()),
    });
    schedule.run(&mut world).unwrap();
    assert_eq!(*finished.borrow(), [second, first]);
    schedule.run(&mut world).unwrap();
    assert_eq!(calls.get(), 2);
    assert_eq!(pending(&schedule), Some(0));
    assert_eq!(waiting.borrow().len(), 2);
    schedule.unregister(&mut world).unwrap();
    world.close().unwrap();
}

#[test]
fn graph_stage_rechecks_conditions_and_runs_only_the_selected_arm() {
    let mut world = World::new().unwrap();
    world.finish_registration().unwrap();
    let mut schedule = Schedule::new();
    let executor = schedule
        .add_executor(Executor::new(ExecutionMode::Serial).unwrap())
        .unwrap();
    let mut ordinary_stage = SystemStage::new_graph(StageId(1), executor);
    let stage = ordinary_stage.graph_config().unwrap();
    let passes = Rc::new(Cell::new(false));
    let seen = Rc::new(RefCell::new(Vec::new()));
    let condition = {
        let passes = Rc::clone(&passes);
        let seen = Rc::clone(&seen);
        stage
            .add_system(
                SystemBuilder::<_, PortSignature<()>>::new(PortFunction::<
                    _,
                    UnitInput,
                    ActionResult,
                >::new(
                    move |(), ()| {
                        seen.borrow_mut().push("condition");
                        Some(if passes.get() { Ok(()) } else { Err(()) })
                    },
                ))
                .build(SystemId(1))
                .unwrap(),
            )
            .unwrap()
    };
    let mut arm = |name, id| {
        let seen = Rc::clone(&seen);
        stage
            .add_system(
                SystemBuilder::new(move || seen.borrow_mut().push(name))
                    .build(SystemId(id))
                    .unwrap(),
            )
            .unwrap()
    };
    let yes = arm("yes", 2);
    let no = arm("no", 3);
    stage
        .set_graph(move |builder| {
            let branch = builder.add_branch("switch", None)?;
            builder.add_action("condition", condition, Some(branch))?;
            builder.add_action("yes", yes, Some(branch))?;
            builder.add_action("no", no, Some(branch))?;
            Ok(())
        })
        .unwrap();
    schedule.add_stage(ordinary_stage).unwrap();
    let rendered = Rc::clone(&seen);
    schedule
        .add_stage(RenderStage::new(StageId(2), 0, move |frames, _| {
            *frames += 1;
            rendered.borrow_mut().push("render");
            Ok(())
        }))
        .unwrap();
    schedule.run(&mut world).unwrap();
    passes.set(true);
    schedule.run(&mut world).unwrap();
    assert_eq!(
        *seen.borrow(),
        ["condition", "no", "render", "condition", "yes", "render"]
    );
    schedule.unregister(&mut world).unwrap();
    world.close().unwrap();
}

#[test]
fn switching_templates_invalidates_both_waits_and_old_results_cannot_wake_new_waits() {
    let mut world = World::new().unwrap();
    world
        .register_component::<Behavior>(StoragePolicy::IndependentOnly)
        .unwrap();
    world.finish_registration().unwrap();
    let mut schedule = Schedule::new();
    let executor = schedule
        .add_executor(Executor::new(ExecutionMode::Serial).unwrap())
        .unwrap();
    let mut stage = BehaviorStage::new(StageId(1), executor).unwrap();
    let results = Rc::new(RefCell::new(Vec::<WakeResult>::new()));
    let ready = Rc::clone(&results);
    let wake = stage
        .add_wake::<Vec<WakeResult>, _>(
            SystemBuilder::<_, PortSignature<()>>::new(PortFunction::<_, UnitInput, _>::new(
                move |(), ()| Some(std::mem::take(&mut *ready.borrow_mut())),
            ))
            .build(SystemId(2))
            .unwrap(),
        )
        .unwrap();
    let waits = Rc::new(RefCell::new(Vec::new()));
    let mut action = |id| {
        let waits = Rc::clone(&waits);
        stage
            .add_action(
                SystemBuilder::<_, PortSignature<()>>::new(
                    PortFunction::<_, OwnedInput<Entity>, _>::new(move |_, ()| {
                        waits.borrow_mut().push(current_wait_id().unwrap());
                        Some(ActionOutcome::Running)
                    }),
                )
                .build(SystemId(id))
                .unwrap(),
                Some(wake),
            )
            .unwrap()
    };
    let a = action(3);
    let b = action(4);
    let old = stage
        .add_template(move |build| {
            let root = build.graph().add_node(
                "both",
                NodeKind::Base,
                ParallelNode::<(), ()>::default(),
                None,
            )?;
            build.add_action("a", a, Some(root))?;
            build.add_action("b", b, Some(root))?;
            Ok(())
        })
        .unwrap();
    let new = stage
        .add_template(move |build| {
            build.add_action("new", a, None)?;
            Ok(())
        })
        .unwrap();
    let entity = world
        .entity_scope(|scope| {
            Ok(scope
                .insert(AllocationDomain(0), ComponentValue(Behavior::new(old)))?
                .forget())
        })
        .unwrap();
    schedule.add_stage(stage).unwrap();
    let pending = |schedule: &Schedule| {
        schedule
            .stage::<BehaviorStage>(StageId(1))
            .unwrap()
            .pending_count(wake)
    };
    schedule.run(&mut world).unwrap();
    assert_eq!(pending(&schedule), Some(2));
    results
        .borrow_mut()
        .extend(waits.borrow().iter().map(|&wait| WakeResult {
            entity,
            wait,
            result: Ok(()),
        }));
    world
        .entity_scope(|scope| {
            *scope.get_mut::<Behavior>(entity)?.unwrap() = Behavior::new(new);
            Ok(())
        })
        .unwrap();
    schedule.run(&mut world).unwrap();
    assert_eq!(pending(&schedule), Some(1));
    assert_eq!(waits.borrow().len(), 3);
    schedule.run(&mut world).unwrap();
    assert_eq!(pending(&schedule), Some(1));
    results.borrow_mut().push(WakeResult {
        entity,
        wait: waits.borrow()[2],
        result: Ok(()),
    });
    schedule.run(&mut world).unwrap();
    assert_eq!(pending(&schedule), Some(0));
    schedule.unregister(&mut world).unwrap();
    world.close().unwrap();
}

#[test]
fn a_switch_from_inside_an_action_defers_the_new_graph_to_the_next_entry() {
    let mut world = World::new().unwrap();
    world
        .register_component::<Behavior>(StoragePolicy::IndependentOnly)
        .unwrap();
    world.finish_registration().unwrap();
    let mut schedule = Schedule::new();
    let executor = schedule
        .add_executor(Executor::new(ExecutionMode::Serial).unwrap())
        .unwrap();
    let mut stage = BehaviorStage::new(StageId(1), executor).unwrap();
    let seen = Rc::new(RefCell::new(Vec::new()));
    let mut record = |id, name| {
        let seen = Rc::clone(&seen);
        stage
            .add_action(
                SystemBuilder::<_, PortSignature<()>>::new(
                    PortFunction::<_, OwnedInput<Entity>, _>::new(move |_, ()| {
                        seen.borrow_mut().push(name);
                        Some(ActionOutcome::Done(Ok(())))
                    }),
                )
                .build(SystemId(id))
                .unwrap(),
                None,
            )
            .unwrap()
    };
    let new_action = record(2, "new");
    let old_tail = record(3, "old tail");
    let new = stage
        .add_template(move |build| {
            build.add_action("new", new_action, None)?;
            Ok(())
        })
        .unwrap();
    let switch_seen = Rc::clone(&seen);
    let switch = stage
        .add_action(
            SystemBuilder::<_, PortSignature<Query<'static, &'static mut Behavior>>>::new(
                PortFunction::<_, OwnedInput<Entity>, _>::new(
                    move |entity, mut query: Query<'_, &'static mut Behavior>| {
                        switch_seen.borrow_mut().push("switch");
                        *query.get_mut(entity).unwrap() = Behavior::new(new);
                        Some(ActionOutcome::Done(Ok(())))
                    },
                ),
            )
            .build(SystemId(4))
            .unwrap(),
            None,
        )
        .unwrap();
    let old = stage
        .add_template(move |build| {
            let root = build.graph().add_node(
                "sequence",
                NodeKind::Base,
                AndNode::<(), ()>::default(),
                None,
            )?;
            build.add_action("switch", switch, Some(root))?;
            build.add_action("old tail", old_tail, Some(root))?;
            Ok(())
        })
        .unwrap();
    world
        .entity_scope(|scope| {
            Ok(scope
                .insert(AllocationDomain(0), ComponentValue(Behavior::new(old)))?
                .forget())
        })
        .unwrap();
    schedule.add_stage(stage).unwrap();
    schedule.run(&mut world).unwrap();
    assert_eq!(*seen.borrow(), ["switch"]);
    schedule.run(&mut world).unwrap();
    assert_eq!(*seen.borrow(), ["switch", "new"]);
    schedule.unregister(&mut world).unwrap();
    world.close().unwrap();
}
