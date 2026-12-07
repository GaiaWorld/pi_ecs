use pi_ecs_app::{
    app::{App, ScheduleLabel},
    defaults::*,
    plugin::Plugin,
};
use pi_ecs_core::world::World;
use pi_ecs_schedule::{
    stage::StageId, stage_compose::SystemGroup, system::SystemId, system_builder::SystemBuilder,
};
use pi_ecs_types::error::EcsError;
use std::{cell::RefCell, rc::Rc};

type Log = Rc<RefCell<Vec<&'static str>>>;
struct Sampling;
struct Consumption;
struct InputProducer(Log);
struct InputConsumer(Log);

impl Plugin for InputConsumer {
    fn build(&self, app: &mut App) -> Result<(), EcsError> {
        let mut schedule = app.schedule_mut(ScheduleLabel::of::<Main>())?;
        let mut stage = schedule.stage_mut(INPUT)?;
        let log = self.0.clone();
        let slot = stage
            .add_system(
                SystemBuilder::new(move || log.borrow_mut().push("consume")).build(SystemId(1))?,
            )
            .map_err(|e| e.error)?;
        stage.in_group(slot, SystemGroup::of::<Consumption>())?;
        stage.group_after(
            SystemGroup::of::<Consumption>(),
            SystemGroup::of::<Sampling>(),
        );
        Ok(())
    }
}

impl Plugin for InputProducer {
    fn build(&self, app: &mut App) -> Result<(), EcsError> {
        let mut schedule = app.schedule_mut(ScheduleLabel::of::<Main>())?;
        let mut stage = schedule.stage_mut(INPUT)?;
        let log = self.0.clone();
        let slot = stage
            .add_system(
                SystemBuilder::new(move || log.borrow_mut().push("sample")).build(SystemId(2))?,
            )
            .map_err(|e| e.error)?;
        stage.in_group(slot, SystemGroup::of::<Sampling>())
    }
}

#[test]
fn default_main_orders_phases_and_resolves_groups_across_plugin_install_order() {
    let mut app = App::new(World::new().unwrap()).unwrap();
    let main = ScheduleLabel::of::<Main>();
    let startup = ScheduleLabel::of::<Startup>();
    assert!(app.schedule_mut(main).is_err());
    app.install_default_schedules().unwrap();
    assert!(app.install_default_schedules().is_err());
    let log = Log::default();
    app.add_plugin(InputConsumer(log.clone())).unwrap();
    app.add_plugin(InputProducer(log.clone())).unwrap();

    let mut add = |label, id: StageId, name| {
        let log = log.clone();
        app.schedule_mut(label)
            .unwrap()
            .stage_mut(id)
            .unwrap()
            .add_system(
                SystemBuilder::new(move || log.borrow_mut().push(name))
                    .build(SystemId(3))
                    .unwrap(),
            )
            .unwrap();
    };
    add(startup, STARTUP, "startup");
    for (id, name) in [
        (PRE_INPUT, "pre-input"),
        (POST_INPUT, "post-input"),
        (PRE_UPDATE, "pre-update"),
        (UPDATE, "update"),
        (POST_UPDATE, "post-update"),
    ] {
        add(main, id, name);
    }
    let mut schedule = app.schedule_mut(main).unwrap();
    assert!(schedule.stage_mut(BEHAVIOR).is_err());
    assert!(schedule.behavior_stage_mut(BEHAVIOR).is_ok());
    app.finish().unwrap();
    app.run(startup).unwrap();
    app.run(main).unwrap();
    assert_eq!(
        *log.borrow(),
        [
            "startup",
            "pre-input",
            "sample",
            "consume",
            "post-input",
            "pre-update",
            "update",
            "post-update"
        ]
    );
    app.close().unwrap();
}
