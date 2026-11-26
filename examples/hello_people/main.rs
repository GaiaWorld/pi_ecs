use pi_ecs::{entity::AllocationDomain, prelude::*};

struct Name(&'static str);

impl Component for Name {
    type Access = PlainAccess;
}

fn main() -> Result<(), EcsError> {
    let mut world = World::new()?;
    world.register_component::<Name>(StoragePolicy::SparseOnly)?;
    world.finish_registration()?;

    for name in ["Elaina Proctor", "Renzo Hume", "Zayna Nieves"] {
        let person = world.insert(AllocationDomain(0), ComponentValue(Name(name)))?;
        let entity = person.forget();
        world.read_scope(|pin| {
            let name = pin.get::<Name>(entity).expect("newly inserted person");
            println!("hello {}!", name.0);
        })?;
    }

    world.close()
}
