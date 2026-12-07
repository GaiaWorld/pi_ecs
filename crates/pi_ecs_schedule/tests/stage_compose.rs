use pi_ecs_core::world::World;
use pi_ecs_schedule::{
    executor::{ExecutionMode, Executor},
    resource_param::{Res, ResMut},
    schedule::Schedule,
    stage::{StageId, SystemStage},
    stage_compose::{branch, chain, group, run_if},
    system::{PortFunction, PortSignature, SystemId, UnitInput},
    system_builder::SystemBuilder,
};
use std::{cell::RefCell, rc::Rc};

#[test]
fn inferred_write_precedes_condition_and_skipped_arms_do_not_block_join() {
    let mut world = World::new().unwrap();
    world.register_resource::<u32>().unwrap();
    world.finish_registration().unwrap();
    world.insert_resource(0u32).unwrap();
    let mut schedule = Schedule::new();
    let executor = schedule
        .add_executor(Executor::new(ExecutionMode::Serial).unwrap())
        .unwrap();
    let mut stage = SystemStage::new(StageId(1), executor);
    let seen = Rc::new(RefCell::new(Vec::new()));
    let log = seen.clone();
    let cond = stage
        .add_condition(
            SystemBuilder::<_, PortSignature<Res<'static, u32>>>::new(PortFunction::<
                _,
                UnitInput,
                bool,
            >::new(
                move |(), value: Res<'_, u32>| {
                    log.borrow_mut().push("condition");
                    Some(*value == 1)
                },
            ))
            .build(SystemId(1))
            .unwrap(),
        )
        .unwrap();
    let log = seen.clone();
    let yes = stage
        .add_system(
            SystemBuilder::new(move |mut value: ResMut<'_, u32>| {
                log.borrow_mut().push("yes");
                *value = 2;
            })
            .build(SystemId(2))
            .unwrap(),
        )
        .unwrap();
    let mut record = |id, name| {
        let log = seen.clone();
        stage
            .add_system(
                SystemBuilder::new(move || log.borrow_mut().push(name))
                    .build(SystemId(id))
                    .unwrap(),
            )
            .unwrap()
    };
    let no = record(3, "no");
    let join = record(4, "join");
    let log = seen.clone();
    let writer = stage
        .add_system(
            SystemBuilder::new(move |mut value: ResMut<'_, u32>| {
                log.borrow_mut().push("writer");
                *value = 1;
            })
            .build(SystemId(5))
            .unwrap(),
        )
        .unwrap();
    stage.after(yes, writer);
    stage.compose(chain([branch(cond, yes, group([no.into()])), join.into()]));
    schedule.add_stage(stage).unwrap();
    schedule.run(&mut world).unwrap();
    assert_eq!(*seen.borrow(), ["writer", "condition", "yes", "join"]);
    schedule.unregister(&mut world).unwrap();
    world.close().unwrap();
}

#[test]
fn explicit_read_before_write_wins_and_false_run_if_still_joins() {
    let mut world = World::new().unwrap();
    world.register_resource::<u32>().unwrap();
    world.finish_registration().unwrap();
    world.insert_resource(0u32).unwrap();
    let mut schedule = Schedule::new();
    let executor = schedule
        .add_executor(Executor::new(ExecutionMode::Serial).unwrap())
        .unwrap();
    let mut stage = SystemStage::new(StageId(1), executor);
    let writer = stage
        .add_system(
            SystemBuilder::new(|mut value: ResMut<'_, u32>| *value = 1)
                .build(SystemId(1))
                .unwrap(),
        )
        .unwrap();
    let condition = stage
        .add_condition(
            SystemBuilder::<_, PortSignature<Res<'static, u32>>>::new(PortFunction::<
                _,
                UnitInput,
                bool,
            >::new(
                |(), value: Res<'_, u32>| Some(*value != 0),
            ))
            .build(SystemId(2))
            .unwrap(),
        )
        .unwrap();
    let skipped = stage
        .add_system(
            SystemBuilder::new(|| -> () { panic!("unselected arm") })
                .build(SystemId(3))
                .unwrap(),
        )
        .unwrap();
    stage.compose(chain([run_if(condition, skipped), writer.into()]));
    schedule.add_stage(stage).unwrap();
    schedule.run(&mut world).unwrap();
    world
        .read_scope(|pin| {
            assert_eq!(*pin.resource::<u32>().unwrap(), 1);
            Ok::<(), pi_ecs_types::error::EcsError>(())
        })
        .unwrap();
    schedule.unregister(&mut world).unwrap();
    world.close().unwrap();
}

#[test]
fn an_explicit_cycle_is_rejected_at_installation() {
    let mut schedule = Schedule::new();
    let executor = schedule
        .add_executor(Executor::new(ExecutionMode::Serial).unwrap())
        .unwrap();
    let mut stage = SystemStage::new(StageId(1), executor);
    let a = stage
        .add_system(SystemBuilder::new(|| {}).build(SystemId(1)).unwrap())
        .unwrap();
    let b = stage
        .add_system(SystemBuilder::new(|| {}).build(SystemId(2)).unwrap())
        .unwrap();
    stage.compose(chain([a.into(), b.into()]));
    stage.before(b, a);
    let rejected = schedule.add_stage(stage).unwrap_err();
    assert_eq!(
        *rejected.error.current_context(),
        pi_ecs_types::error::ErrorKind::InvalidInput
    );
    assert!(schedule.stage::<SystemStage>(StageId(1)).is_none());
}
