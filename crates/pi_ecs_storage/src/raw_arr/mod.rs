//! ECS-local raw segmented storage, adapted from pi_arr 0.33.0 and pi_buckets 0.5.0.
//! Both upstream crates are dual-licensed under MIT or Apache-2.0.
mod buckets;
mod raw_iter;
mod raw_types;
mod segmented_raw;
pub use raw_iter::{SegmentedRawIter, SegmentedRawSegments};
pub use raw_types::{RawArrError, RawArrSegment};
pub use segmented_raw::SegmentedRawArr;
