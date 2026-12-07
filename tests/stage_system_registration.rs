use pi_ecs::{
    error::{prelude::ErrorInspectExt, ErrorKind},
    prelude::{App, Schedule, ScheduleLabel, StageId, SystemParam, SystemStage, World},
    schedule::{
        executor::{ExecutionMode, Executor, ExecutorId},
        local::{Local, LocalConfig},
        resource_param::ResMut,
        system::{System, SystemFunction, SystemId, SystemPorts},
        system_builder::SystemBuilder,
    },
};
use std::{
    cell::Cell,
    rc::Rc,
};

#[derive(SystemParam)]
struct Step<'w> {
    count: Local<'w, Counted>,
    output: ResMut<'w, Vec<u32>>,
}

fn step(mut step: Step<'_>) {
    step.count.0 += 1;
    step.output.push(step.count.0);
}

struct Explicit(u32);

#[test]
fn direct_sources_run_in_slot_order_with_independent_locals() {
    DEFAULTS.with(|count| count.set(0));
    let mut world = World::new().unwrap();
    world.register_resource::<Vec<u32>>().unwrap();
    world.finish_registration().unwrap();
    world.insert_resource(Vec::<u32>::new()).unwrap();

    let mut schedule = Schedule::new();
    let executor = schedule
        .add_executor(Executor::new(ExecutionMode::Serial).unwrap())
        .unwrap();
    let mut stage = SystemStage::new(StageId(1), executor);
    let first = stage.add_system(step).unwrap();
    let second = stage.add_system(step).unwrap();
    let closure = stage
        .add_system(|mut output: ResMut<'_, Vec<u32>>| output.push(100))
        .unwrap();
    let configured = stage
        .add_system(SystemBuilder::with_config(
            |mut local: Local<'_, Explicit>, mut output: ResMut<'_, Vec<u32>>| {
                local.0 += 1;
                output.push(local.0);
            },
            (LocalConfig::new(Explicit(10)), ()),
        ))
        .unwrap();
    let existing = stage
        .add_system(
            SystemBuilder::new(|mut output: ResMut<'_, Vec<u32>>| output.push(200))
                .build(SystemId(7))
                .unwrap(),
        )
        .unwrap();
    assert_eq!(
        [first, second, closure, configured, existing],
        [0, 1, 2, 3, 4]
    );
    assert_ne!(stage.system_id_at(first), stage.system_id_at(second));
    assert_eq!(stage.system_id_at(existing), Some(SystemId(7)));
    stage.before(closure, second);
    stage.after(first, second);
    stage.after(configured, first);
    stage.after(existing, configured);
    schedule.add_stage(stage).unwrap();

    schedule.run(&mut world).unwrap();
    schedule.run(&mut world).unwrap();
    let output = world
        .read_scope(|pin| pin.resource::<Vec<u32>>().cloned())
        .unwrap();
    assert_eq!(output.unwrap(), [100, 1, 1, 11, 200, 100, 2, 2, 12, 200]);
    DEFAULTS.with(|count| assert_eq!(count.get(), 2));
    schedule.unregister(&mut world).unwrap();
    world.close().unwrap();
}

#[test]
fn automatic_ids_skip_explicit_history_and_survive_unregistration() {
    let mut stage = SystemStage::new(StageId(1), ExecutorId(0));
    let mut world = World::new().unwrap();
    world.finish_registration().unwrap();
    let high = SystemId(u64::MAX);
    let explicit = stage
        .add_system(SystemBuilder::new(|| {}).build(high).unwrap())
        .unwrap();
    stage.unregister_system(high, &mut world).unwrap();
    assert_eq!(stage.system_id_at(explicit), Some(high));

    let auto = stage.add_system(|| {}).unwrap();
    let auto_id = stage.system_id_at(auto).unwrap();
    assert_eq!((auto, auto_id), (1, SystemId(u64::MAX - 1)));
    stage.unregister_system(auto_id, &mut world).unwrap();
    assert_eq!(stage.system_id_at(auto), Some(auto_id));
    for id in [high, auto_id] {
        let rejected = stage
            .add_system(SystemBuilder::new(|| {}).build(id).unwrap())
            .unwrap_err();
        assert_eq!(rejected.error.current_kind(), &ErrorKind::AlreadyExists);
        assert_eq!(rejected.value.id(), id);
    }
    let next = stage.add_system(|| {}).unwrap();
    assert_eq!(next, 2);
    assert_eq!(stage.system_id_at(next), Some(SystemId(u64::MAX - 2)));
    assert_eq!(stage.system_id_at(next + 1), None);
    world.close().unwrap();
}

#[test]
fn app_configuration_id_can_be_used_to_unregister_after_running() {
    let mut app = App::new(World::new().unwrap()).unwrap();
    let label = ScheduleLabel::of::<()>();
    let stage_id = StageId(1);
    let calls = Rc::new(Cell::new(0));
    app.add_schedule(label, Schedule::new()).unwrap();
    let id = {
        let mut config = app.schedule_mut(label).unwrap();
        let executor = config
            .add_executor(Executor::new(ExecutionMode::Serial).unwrap())
            .unwrap();
        config
            .add_stage(SystemStage::new(stage_id, executor))
            .unwrap();
        let mut stage = config.stage_mut(stage_id).unwrap();
        let observed = Rc::clone(&calls);
        let slot = stage
            .add_system(move || observed.set(observed.get() + 1))
            .unwrap();
        assert_eq!(stage.system_id_at(slot + 1), None);
        stage.system_id_at(slot).unwrap()
    };
    app.finish().unwrap();
    app.run(label).unwrap();
    assert_eq!(calls.get(), 1);
    app.unregister_system(label, stage_id, id).unwrap();
    app.run(label).unwrap();
    assert_eq!(calls.get(), 1);
    app.close().unwrap();
}

thread_local! {
    static DEFAULTS: Cell<usize> = const { Cell::new(0) };
}

struct Counted(u32);

impl Default for Counted {
    fn default() -> Self {
        DEFAULTS.with(|count| count.set(count.get() + 1));
        Self(0)
    }
}

struct PortProbe {
    reads: Rc<Cell<usize>>,
    requires_flow: bool,
}

impl SystemFunction<()> for PortProbe {
    type Param = (Local<'static, Counted>,);

    fn call<'run>(&mut self, _: (Local<'run, Counted>,)) {}

    fn ports(&self) -> SystemPorts {
        self.reads.set(self.reads.get() + 1);
        SystemPorts {
            requires_flow: self.requires_flow,
            ..SystemPorts::unit()
        }
    }
}

#[test]
fn graph_rejects_before_ports_and_ordinary_rejection_preserves_input() {
    DEFAULTS.with(|count| count.set(0));
    let mut graph = SystemStage::new_graph(StageId(1), ExecutorId(0));
    let mut ordinary = SystemStage::new(StageId(2), ExecutorId(0));
    let reads = Rc::new(Cell::new(0));
    let probe = PortProbe {
        reads: Rc::clone(&reads),
        requires_flow: true,
    };
    let rejected = graph.add_system(probe).unwrap_err();
    assert_eq!(rejected.error.current_kind(), &ErrorKind::Unsupported);
    assert!(Rc::ptr_eq(&reads, &rejected.value.reads));
    assert_eq!(reads.get(), 0);
    let rejected = ordinary.add_system(rejected.value).unwrap_err();
    assert_eq!(rejected.error.current_kind(), &ErrorKind::InvalidInput);
    assert!(Rc::ptr_eq(&reads, &rejected.value.reads));
    assert_eq!(reads.get(), 1);
    DEFAULTS.with(|count| assert_eq!(count.get(), 0));

    let builder = SystemBuilder::with_config(rejected.value, (LocalConfig::new(Counted(0)),));
    let rejected = graph.add_system(builder).unwrap_err();
    assert_eq!(rejected.error.current_kind(), &ErrorKind::Unsupported);
    assert_eq!(reads.get(), 1);
    let rejected = ordinary.add_system(rejected.value).unwrap_err();
    assert_eq!(rejected.error.current_kind(), &ErrorKind::InvalidInput);
    assert_eq!(reads.get(), 2);
    let restored = rejected.value.build(SystemId(32)).unwrap();
    let rejected = ordinary.add_system(restored).unwrap_err();
    assert_eq!(rejected.error.current_kind(), &ErrorKind::InvalidInput);
    assert_eq!(rejected.value.id(), SystemId(32));
    assert!(rejected.value.ports().requires_flow);
    assert_eq!(reads.get(), 3);
    assert_eq!(graph.system_id_at(0), None);
    assert_eq!(ordinary.system_id_at(0), None);
    DEFAULTS.with(|count| assert_eq!(count.get(), 0));

    let unit_probe = || PortProbe {
        reads: Rc::clone(&reads),
        requires_flow: false,
    };
    assert_eq!(ordinary.add_system(unit_probe()).unwrap(), 0);
    assert_eq!(reads.get(), 4);
    DEFAULTS.with(|count| assert_eq!(count.get(), 1));
    let builder = SystemBuilder::with_config(unit_probe(), (LocalConfig::new(Counted(0)),));
    assert_eq!(ordinary.add_system(builder).unwrap(), 1);
    assert_eq!(reads.get(), 5);
    DEFAULTS.with(|count| assert_eq!(count.get(), 1));
    assert_eq!(ordinary.system_id_at(0), Some(SystemId(u64::MAX)));
    assert_eq!(ordinary.system_id_at(1), Some(SystemId(u64::MAX - 1)));
}
