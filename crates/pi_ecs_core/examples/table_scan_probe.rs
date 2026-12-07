//! End-to-end Table query scan; entity installation is outside the timed loop.
use pi_ecs_core::{
    bundle::ComponentValue,
    component::{Component, PlainAccess, StoragePolicy},
    world::World,
};
use pi_ecs_types::entity::AllocationDomain;
use std::hint::black_box;

const ROWS: u32 = 65_536;
struct Value(u64);
impl Component for Value {
    type Access = PlainAccess;
}

struct Fixture {
    world: World,
    query: pi_ecs_core::query::QueryState<&'static Value>,
}

impl Fixture {
    fn new() -> Self {
        let mut world = World::new().unwrap();
        let component = world
            .register_component::<Value>(StoragePolicy::TableEligible)
            .unwrap();
        world.register_table(&[component]).unwrap();
        world.finish_registration().unwrap();
        for n in 1..=ROWS {
            world
                .entity_scope(|scope| {
                    Ok(scope
                        .insert(AllocationDomain(0), ComponentValue(Value(u64::from(n))))?
                        .forget())
                })
                .unwrap();
        }
        let query = world.query_state::<&Value>().unwrap();
        Self { world, query }
    }

    fn scan(&mut self, repeats: u32) -> u64 {
        self.world
            .entity_scope(|scope| {
                let query = scope.bind_read_query(&mut self.query)?;
                Ok((0..repeats)
                    .map(|_| query.iter().unwrap().map(|v| black_box(v.0)).sum::<u64>())
                    .sum())
            })
            .unwrap()
    }
}

thread_local! {
    static FIXTURE: std::cell::RefCell<Option<Fixture>> = const { std::cell::RefCell::new(None) };
}

#[cfg_attr(target_arch = "wasm32", no_mangle)]
pub extern "C" fn prepare() {
    FIXTURE.with(|slot| *slot.borrow_mut() = Some(Fixture::new()));
}

#[cfg_attr(target_arch = "wasm32", no_mangle)]
pub extern "C" fn scan(repeats: u32) -> u64 {
    FIXTURE.with(|slot| slot.borrow_mut().as_mut().unwrap().scan(repeats))
}

#[cfg(target_arch = "wasm32")]
fn main() {}

#[cfg(not(target_arch = "wasm32"))]
fn main() {
    prepare();
    let repeats = 32;
    let mut times = [0.0; 9];
    black_box(scan(repeats));
    for time in &mut times {
        let start = std::time::Instant::now();
        let checksum = scan(repeats);
        *time = start.elapsed().as_secs_f64() * 1000.0;
        assert_eq!(
            checksum,
            u64::from(ROWS) * u64::from(ROWS + 1) / 2 * u64::from(repeats)
        );
    }
    times.sort_by(f64::total_cmp);
    println!("table-scan: {:.3} ms / {} rows", times[4], ROWS * repeats);
    FIXTURE.with(|slot| slot.borrow_mut().take().unwrap().world.close().unwrap());
}
