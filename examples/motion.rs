use pi_ecs::{
    entity::AllocationDomain,
    prelude::*,
    schedule::{
        executor::{ExecutionMode, Executor},
        stage::{SystemStage, StageId},
        system::SystemId,
        system_builder::SystemBuilder,
    },
};

struct Position(i32);
impl Component for Position {
    type Access = PlainAccess;
}

struct Velocity(i32);
impl Component for Velocity {
    type Access = PlainAccess;
}

#[derive(QueryData)]
struct Motion {
    entity: Entity,
    position: &'static Position,
    velocity: Option<&'static Velocity>,
}

#[cfg(test)]
#[test]
fn named_write_query_projects_fields_without_changing_matching() {
    #[derive(QueryData)]
    struct WriteMotion {
        position: &'static mut Position,
        velocity: Option<&'static mut Velocity>,
    }

    let mut world = World::new().unwrap();
    world
        .register_component::<Position>(StoragePolicy::TableEligible)
        .unwrap();
    world
        .register_component::<Velocity>(StoragePolicy::IndependentOnly)
        .unwrap();
    world.finish_registration().unwrap();
    let id = world
        .entity_scope(|scope| {
            Ok(scope
                .insert(AllocationDomain(0), ComponentValue(Position(4)))?
                .forget())
        })
        .unwrap();
    let mut state = world.query_state::<WriteMotion>().unwrap();
    world
        .entity_scope(|scope| {
            let mut query = scope.bind_query(&mut state)?;
            let item = query.get(id)?;
            let position: &Position = item.position;
            assert_eq!(position.0, 4);
            assert!(item.velocity.is_none());
            query.get_mut(id)?.position.0 += 3;
            let item = query.lookup_cursor()?.get(id)?;
            assert_eq!(item.position.0, 7);
            assert!(item.velocity.is_none());
            Ok(())
        })
        .unwrap();
    state.unregister_tracking(&mut world).unwrap();
    world.close().unwrap();
}

fn seed_stationary(mut insert: Insert<'_, ComponentValue<Position>>) {
    // Keep the strong responsibility until this one-shot example closes the World.
    insert.insert(ComponentValue(Position(4))).unwrap().forget();
}

fn seed_moving(mut insert: Insert<'_, (ComponentValue<Position>, ComponentValue<Velocity>)>) {
    insert
        .insert((ComponentValue(Position(10)), ComponentValue(Velocity(3))))
        .unwrap()
        .forget();
}

fn read_motion(query: Query<'_, Motion>) {
    for item in query.iter().unwrap() {
        let next = item.position.0 + item.velocity.map_or(0, |velocity| velocity.0);
        println!("position={} next={next}", item.position.0);
        let _entity = item.entity;
    }
}

struct Frame;

fn main() -> Result<(), EcsError> {
    let mut app = App::new(World::new()?).map_err(|rejected| rejected.error)?;
    let mut world = app.world_mut()?;
    let position = world.register_component::<Position>(StoragePolicy::TableEligible)?;
    world.register_component::<Velocity>(StoragePolicy::IndependentOnly)?;
    world.register_table(&[position])?;

    let mut schedule = Schedule::new();
    let executor = schedule.add_executor(Executor::new(ExecutionMode::Serial)?)?;
    let mut stage = SystemStage::new(StageId(0), executor);
    // Register the reader first to demonstrate the inferred Insert -> reader edge.
    stage
        .add_system(SystemBuilder::new(read_motion).build(SystemId(0))?)
        .map_err(|rejected| rejected.error)?;
    stage
        .add_system(SystemBuilder::new(seed_stationary).build(SystemId(1))?)
        .map_err(|rejected| rejected.error)?;
    stage
        .add_system(SystemBuilder::new(seed_moving).build(SystemId(2))?)
        .map_err(|rejected| rejected.error)?;
    schedule
        .add_stage(stage)
        .map_err(|rejected| rejected.error)?;

    let frame = ScheduleLabel::of::<Frame>();
    app.add_schedule(frame, schedule)
        .map_err(|rejected| rejected.error)?;
    app.finish()?;
    app.run(frame)?;
    app.close()
}
