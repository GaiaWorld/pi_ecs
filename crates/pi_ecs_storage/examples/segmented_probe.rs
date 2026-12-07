//! Compares a contiguous Vec baseline and the local raw array on identical u64 slots.
use pi_ecs_storage::raw_arr::{RawArrSegment, SegmentedRawArr};
use std::{alloc::Layout, hint::black_box, ops::Range};

const SLOTS: usize = 65_536;

unsafe fn init_slot(ptr: *mut u8) {
    unsafe { ptr.cast::<u64>().write(0) };
}

// Fixture-specific adapter so both backends run the same timed loops.
struct ContiguousSlots(Vec<u64>);

impl ContiguousSlots {
    fn new() -> Self {
        Self(Vec::new())
    }

    fn alloc(&mut self, index: usize) -> Option<*mut u8> {
        if index >= self.0.len() {
            self.0.resize(index + 1, 0);
        }
        Some(std::ptr::from_mut(&mut self.0[index]).cast())
    }

    fn get(&self, index: usize) -> Option<*mut u8> {
        Some(std::ptr::from_ref(self.0.get(index)?).cast_mut().cast())
    }

    fn segments(&self, range: Range<usize>) -> impl Iterator<Item = RawArrSegment> + '_ {
        let start = range.start;
        let values = &self.0[range];
        std::iter::once(RawArrSegment {
            start,
            ptr: values.as_ptr().cast_mut().cast(),
            len: values.len(),
        })
    }
}

macro_rules! probe {
    ($name:ident, $array:ty, $new:expr) => {
        mod $name {
            use super::*;

            thread_local! {
                static FIXTURE: std::cell::RefCell<Option<$array>> = const { std::cell::RefCell::new(None) };
            }

            pub fn prepare() {
                FIXTURE.with(|fixture| *fixture.borrow_mut() = Some(populated()));
            }

            pub fn populated() -> $array {
                let mut slots = $new;
                for i in 0..SLOTS {
                    let slot = slots.alloc(i).unwrap();
                    unsafe { slot.cast::<u64>().write(i as u64 + 1) };
                }
                slots
            }

            pub fn run(case: u32, repeats: u32) -> u64 {
                if case == 3 {
                    return (0..repeats)
                        .map(|_| {
                            let slots = populated();
                            let result =
                                unsafe { slots.get(SLOTS - 1).unwrap().cast::<u64>().read() };
                            black_box(&slots);
                            result
                        })
                        .sum();
                }
                FIXTURE.with(|fixture| {
                    let mut fixture = fixture.borrow_mut();
                    run_populated(fixture.as_mut().expect("prepare benchmark fixture"), case, repeats)
                })
            }

            fn run_populated(mut slots: &mut $array, case: u32, repeats: u32) -> u64 {
                let mut sum = 0u64;
                for _ in 0..repeats {
                    match case {
                        0 | 1 => {
                            for i in 0..SLOTS {
                                // Odd multiplier permutes the entire power-of-two range.
                                let index = if case == 0 {
                                    i
                                } else {
                                    i.wrapping_mul(40_503) & (SLOTS - 1)
                                };
                                let slot = black_box(&slots).get(index).unwrap();
                                sum += unsafe { slot.cast::<u64>().read() };
                            }
                        }
                        2 => {
                            for segment in black_box(&slots).segments(0..SLOTS) {
                                // Every slot in this fixture holds an initialized u64.
                                let values = unsafe {
                                    std::slice::from_raw_parts(
                                        segment.ptr.cast::<u64>(),
                                        segment.len,
                                    )
                                };
                                sum += values.iter().sum::<u64>();
                            }
                        }
                        4 => {
                            // Raw-slot removal/reinsertion; excludes ECS owner and tick bookkeeping.
                            for i in 0..SLOTS {
                                let index = i.wrapping_mul(40_503) & (SLOTS - 1);
                                let slot =
                                    black_box(&mut slots).alloc(index).unwrap().cast::<u64>();
                                unsafe {
                                    let value = slot.read();
                                    sum += value;
                                    slot.write(black_box(value));
                                }
                            }
                        }
                        _ => unreachable!(),
                    }
                }
                sum
            }
        }
    };
}

probe!(contiguous, ContiguousSlots, ContiguousSlots::new());
probe!(segmented, SegmentedRawArr, unsafe {
    SegmentedRawArr::new(Layout::new::<u64>(), init_slot, None)
});

#[cfg(target_arch = "wasm32")]
#[no_mangle]
pub extern "C" fn measure(backend: u32, case: u32, repeats: u32) -> u64 {
    run(backend, case, repeats)
}

#[cfg_attr(target_arch = "wasm32", no_mangle)]
pub extern "C" fn prepare() {
    contiguous::prepare();
    segmented::prepare();
}

fn run(backend: u32, case: u32, repeats: u32) -> u64 {
    match backend {
        0 => contiguous::run(case, repeats),
        1 => segmented::run(case, repeats),
        _ => unreachable!(),
    }
}

#[cfg(target_arch = "wasm32")]
fn main() {}

#[cfg(not(target_arch = "wasm32"))]
fn main() {
    prepare();
    let cases = [
        "scan-by-index",
        "permuted-lookup",
        "scan-by-segment",
        "fresh-growth",
        "slot-reuse",
    ];
    for (case, name) in cases.into_iter().enumerate() {
        let repeats = if case == 3 { 1 } else { 256 };
        let mut samples = [[0.0; 9]; 2];
        for round in 0..10 {
            for backend in [round % 2, 1 - round % 2] {
                let start = std::time::Instant::now();
                let checksum = black_box(run(backend as u32, case as u32, repeats));
                let elapsed = start.elapsed().as_secs_f64() * 1000.0;
                let expected = if case == 3 {
                    SLOTS as u64
                } else {
                    SLOTS as u64 * (SLOTS as u64 + 1) / 2
                };
                assert_eq!(checksum, expected * u64::from(repeats));
                if round > 0 {
                    samples[backend][round - 1] = elapsed;
                }
            }
        }
        for values in &mut samples {
            values.sort_by(f64::total_cmp);
        }
        let (a, b) = (samples[0][4], samples[1][4]);
        println!(
            "{name:18} contiguous={a:8.3} ms segmented={b:8.3} ms ratio={:.2}x",
            b / a
        );
    }
}
