//! Steady-state successful sparse lookups; setup is excluded.
use pi_arr::SegmentedRawArr;
use pi_ecs_core::{
    bundle::ComponentValue,
    component::{Component, PlainAccess, StoragePolicy},
    world::World,
};
use pi_ecs_storage::sparse_set::SparseSetStorage;
use pi_ecs_types::{
    component::ComponentId,
    entity::{slot_index, AllocationDomain, Entity},
};
use std::{alloc::Layout, hint::black_box};

const ROWS: usize = 65_536;
struct Value(u64);
impl Component for Value {
    type Access = PlainAccess;
}

struct Fixture {
    world: World,
    sparse: SparseSetStorage,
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
            .register_component::<Value>(StoragePolicy::SparseOnly)
            .unwrap();
        world.finish_registration().unwrap();
        let layout = Layout::new::<u64>();
        let mut sparse = SparseSetStorage::sparse_array(component, layout).unwrap();
        let mut raw = unsafe { SegmentedRawArr::new(layout, init_slot, None) };
        let mut keys = Vec::with_capacity(ROWS);
        for n in 1..=ROWS as u64 {
            let key = world
                .insert(AllocationDomain(0), ComponentValue(Value(n)))
                .unwrap()
                .forget();
            sparse.prepare(key).unwrap();
            let mut value = n;
            unsafe {
                sparse.insert_raw(key, std::ptr::from_mut(&mut value).cast(), layout);
                raw.alloc(slot_index(&key) as usize)
                    .unwrap()
                    .cast::<u64>()
                    .write(n);
            }
            keys.push(key);
        }
        let query = world.query::<&Value>().unwrap();
        Self {
            world,
            sparse,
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
                black_box(&self.sparse)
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
            3 => {
                // SAFETY: the fixture exclusively owns the World and issues only shared reads.
                let query = unsafe { self.query.query(&mut self.world) }.unwrap();
                sum(&self.keys, repeats, |key| {
                    black_box(&query).get(key).unwrap().0
                })
            }
            4 => {
                // SAFETY: the fixture exclusively owns the World and issues only shared reads.
                let query = unsafe { self.query.query(&mut self.world) }.unwrap();
                let mut cursor = query.lookup_cursor().unwrap();
                sum(&self.keys, repeats, |key| {
                    black_box(&mut cursor).get(key).unwrap().0
                })
            }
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
        "sparse-get",
        "world-pin",
        "query-get",
        "query-cursor",
    ];
    let mut times = [[0.0; 9]; 5];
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
