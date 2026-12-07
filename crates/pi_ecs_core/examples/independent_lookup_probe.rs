//! Steady-state successful independent lookups; setup is excluded.
use pi_ecs_core::{
    bundle::ComponentValue,
    component::{Component, PlainAccess, StoragePolicy},
    world::World,
};
use pi_ecs_storage::independent_storage::IndependentStorage;
use pi_ecs_storage::raw_arr::SegmentedRawArr;
use pi_ecs_types::{
    component::ComponentId,
    entity::{AllocationDomain, Entity, slot_index},
};
use std::{alloc::Layout, hint::black_box};

const ROWS: usize = 65_536;
struct Value(u64);
impl Component for Value {
    type Access = PlainAccess;
}

struct Fixture {
    world: World,
    independent: IndependentStorage,
    raw: SegmentedRawArr,
    query: pi_ecs_core::query::QueryState<&'static Value>,
    keys: Vec<Entity>,
}

unsafe fn init_slot(slot: *mut u8) {
    unsafe { slot.cast::<u64>().write(0) };
}

impl Fixture {
    fn new() -> Self {
        let mut world = World::new().unwrap();
        let component: ComponentId = world
            .register_component::<Value>(StoragePolicy::IndependentOnly)
            .unwrap();
        world.finish_registration().unwrap();
        let layout = Layout::new::<u64>();
        let mut independent = IndependentStorage::new(component, layout).unwrap();
        let mut raw = unsafe { SegmentedRawArr::new(layout, init_slot, None) };
        let mut keys = Vec::with_capacity(ROWS);
        for n in 1..=ROWS as u64 {
            let key = world
                .entity_scope(|scope| {
                    Ok(scope
                        .insert(AllocationDomain(0), ComponentValue(Value(n)))?
                        .forget())
                })
                .unwrap();
            independent.prepare(key).unwrap();
            let mut value = n;
            unsafe {
                independent.insert_raw(key, std::ptr::from_mut(&mut value).cast(), layout);
                raw.alloc(slot_index(&key) as usize)
                    .unwrap()
                    .cast::<u64>()
                    .write(n);
            }
            keys.push(key);
        }
        let query = world.query_state::<&Value>().unwrap();
        Self {
            world,
            independent,
            raw,
            query,
            keys,
        }
    }

    fn measure(&mut self, case: u32, repeats: u32) -> u64 {
        match case {
            0 => sum(&self.keys, repeats, |key| unsafe {
                black_box(&self.raw)
                    .get(slot_index(&key) as usize)
                    .unwrap()
                    .cast::<u64>()
                    .read()
            }),
            1 => sum(&self.keys, repeats, |key| unsafe {
                black_box(&self.independent)
                    .get(key)
                    .unwrap()
                    .as_non_null()
                    .cast::<u64>()
                    .as_ptr()
                    .read()
            }),
            2 => self
                .world
                .read_scope(|pin| {
                    sum(&self.keys, repeats, |key| {
                        black_box(&pin).get::<Value>(key).unwrap().0
                    })
                })
                .unwrap(),
            3 => self
                .world
                .entity_scope(|scope| {
                    let query = scope.bind_read_query(&mut self.query)?;
                    Ok(sum(&self.keys, repeats, |key| {
                        black_box(&query).get(key).unwrap().0
                    }))
                })
                .unwrap(),
            4 => self
                .world
                .entity_scope(|scope| {
                    let query = scope.bind_read_query(&mut self.query)?;
                    let mut cursor = query.lookup_cursor().unwrap();
                    Ok(sum(&self.keys, repeats, |key| {
                        black_box(&mut cursor).get(key).unwrap().0
                    }))
                })
                .unwrap(),
            5 => self
                .world
                .entity_scope(|scope| {
                    Ok(sum(&self.keys, repeats, |key| {
                        let mut value = black_box(&mut *scope)
                            .get_mut::<Value>(key)
                            .unwrap()
                            .unwrap();
                        value.0 = black_box(value.0);
                        value.0
                    }))
                })
                .unwrap(),
            6 => self
                .world
                .entity_scope(|scope| {
                    Ok(sum(&self.keys, repeats, |key| {
                        let mut value = black_box(&mut *scope).query::<&mut Value>(key).unwrap();
                        value.0 = black_box(value.0);
                        value.0
                    }))
                })
                .unwrap(),
            _ => unreachable!(),
        }
    }
}

#[inline]
fn sum(keys: &[Entity], repeats: u32, mut read: impl FnMut(Entity) -> u64) -> u64 {
    let mut checksum = 0;
    for _ in 0..repeats {
        for i in 0..ROWS {
            let key = keys[i.wrapping_mul(40_503) & (ROWS - 1)];
            checksum += black_box(read(black_box(key)));
        }
    }
    checksum
}

thread_local! {
    static FIXTURE: std::cell::RefCell<Option<Fixture>> = const { std::cell::RefCell::new(None) };
}

#[cfg_attr(target_arch = "wasm32", no_mangle)]
pub extern "C" fn prepare() {
    FIXTURE.with(|slot| *slot.borrow_mut() = Some(Fixture::new()));
}

#[cfg_attr(target_arch = "wasm32", no_mangle)]
pub extern "C" fn measure(case: u32, repeats: u32) -> u64 {
    FIXTURE.with(|slot| slot.borrow_mut().as_mut().unwrap().measure(case, repeats))
}

#[cfg(target_arch = "wasm32")]
fn main() {}

#[cfg(not(target_arch = "wasm32"))]
fn main() {
    prepare();
    let repeats = 16;
    let expected = ROWS as u64 * (ROWS as u64 + 1) / 2 * u64::from(repeats);
    let names = [
        "raw-slot",
        "independent-get",
        "world-pin",
        "query-get",
        "query-cursor",
        "scope-get-mut",
        "scope-query",
    ];
    let mut times = [[0.0; 9]; 7];
    for round in 0..10 {
        for n in 0..names.len() {
            let case = (n + round) % names.len();
            let start = std::time::Instant::now();
            let checksum = measure(case as u32, repeats);
            let elapsed = start.elapsed().as_secs_f64() * 1000.0;
            assert_eq!(checksum, expected);
            if round > 0 {
                times[case][round - 1] = elapsed;
            }
        }
    }
    for (name, mut samples) in names.into_iter().zip(times) {
        samples.sort_by(f64::total_cmp);
        println!(
            "lookup {name:12} {:.3} ms / {} keys",
            samples[4],
            ROWS * repeats as usize
        );
    }
    FIXTURE.with(|slot| slot.borrow_mut().take().unwrap().world.close().unwrap());
}
