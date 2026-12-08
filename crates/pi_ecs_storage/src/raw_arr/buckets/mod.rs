//! Raw subset ported from pi_buckets 0.5.0.
mod raw_buckets_inner;
// skip the shorter buckets to avoid unnecessary allocations.
// this also reduces the maximum capacity of a arr.
/// 首桶元素数，也是索引映射时跳过的小桶总容量。
pub const SKIP: usize = 32;
/// 首桶容量的以 2 为底的指数。
pub const SKIP_BUCKET: usize = ((usize::BITS - SKIP.leading_zeros()) as usize) - 1;
/// 可寻址的桶数量。
pub const BUCKETS: usize = (u32::BITS as usize) - SKIP_BUCKET;
/// 最大有效索引而非长度；半开范围的最大结束位置为 `MAX_ENTRIES + 1`。
pub const MAX_ENTRIES: usize = (u32::MAX as usize) - SKIP;

mod location;
pub use location::Location;

include!("raw_buckets.rs");
