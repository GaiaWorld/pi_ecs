use pi_ecs::{entity::AllocationDomain, prelude::*};

#[derive(Component)]
struct Name(&'static str);

fn main() -> Result<(), EcsError> {
    let mut world = World::new()?;
    world.register_component::<Name>(StoragePolicy::IndependentOnly)?;
    world.finish_registration()?;

    for name in ["Elaina Proctor", "Renzo Hume", "Zayna Nieves"] {
        let entity = world.entity_scope(|scope| {
            Ok(scope
                .insert(AllocationDomain(0), ComponentValue(Name(name)))?
                .forget())
        })?;
        world.read_scope(|pin| {
            let name = pin.get::<Name>(entity).expect("newly inserted person");
            println!("hello {}!", name.0);
        })?;
    }

    world.close()
}
