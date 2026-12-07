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

/// 已验证的桶内元素位置，不表示迭代终点或尾后位置，也不保证对应桶已分配。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Location {
    /// 小于 BUCKETS 的已验证桶编号。
    bucket: usize,
    /// 小于所属桶长的已验证桶内偏移。
    entry: usize,
    /// 由桶编号推导并缓存的正元素数。
    len: usize,
}
impl Default for Location {
    /// 返回首桶首元素的位置，不触发桶分配。
    #[inline]
    fn default() -> Self {
        Self::new(0, 0)
    }
}
impl Location {
    /// 从桶编号和桶内偏移构造位置，缓存由桶编号推导的长度。
    /// `bucket >= BUCKETS` 或 `entry >= bucket_len(bucket)` 时 panic。
    /// - `bucket`：小于 BUCKETS 的桶编号。
    /// - `entry`：小于该桶长度的元素偏移。
    #[inline]
    pub const fn new(bucket: usize, entry: usize) -> Self {
        let len = Self::bucket_len(bucket);
        assert!(entry < len, "invalid entry");
        Self { bucket, entry, len }
    }
    /// 从无前缀的逻辑索引构造位置；`index > MAX_ENTRIES` 时 panic。
    /// - `index`：无前缀逻辑索引，最大 MAX_ENTRIES。
    #[inline]
    pub const fn of(index: usize) -> Self {
        assert!(index <= MAX_ENTRIES, "exceeded maximum index");
        let skipped = index + SKIP;
        let bucket = (usize::BITS - skipped.leading_zeros()) as usize - SKIP_BUCKET - 1;
        let len = Self::bucket_len(bucket);
        Self {
            bucket,
            entry: skipped - len,
            len,
        }
    }
    /// 返回已验证的桶编号，始终小于 `BUCKETS`。
    /// - `self`：已验证的位置，读取不改变状态。
    #[inline]
    pub const fn bucket_index(&self) -> usize {
        self.bucket
    }
    /// 返回桶内偏移，始终小于所属桶的长度。
    /// - `self`：已验证的位置，读取不改变状态。
    #[inline]
    pub const fn entry(&self) -> usize {
        self.entry
    }
    /// 返回所属整桶的元素数（恒为正数），不是当前位置之后的剩余长度。
    /// - `self`：已验证的位置，读取不改变状态。
    #[allow(clippy::len_without_is_empty)] // 表示所属桶容量，不是 Location 集合长度。
    #[inline]
    pub const fn len(&self) -> usize {
        self.len
    }
    /// 返回桶编号对应的元素数；`bucket >= BUCKETS` 时 panic。
    /// - `bucket`：小于 BUCKETS 的桶编号。
    pub const fn bucket_len(bucket: usize) -> usize {
        assert!(bucket < BUCKETS, "invalid bucket");
        1usize << (bucket + SKIP_BUCKET)
    }
}

include!("raw_buckets.rs");
