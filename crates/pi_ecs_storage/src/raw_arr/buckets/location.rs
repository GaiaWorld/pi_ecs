#[path = "location_inner.rs"]
mod location_inner;

/// # 用途
/// 已验证的桶内元素位置，不表示迭代终点或尾后位置，也不保证对应桶已分配。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Location {
    /// # 用途
    /// 小于 BUCKETS 的已验证桶编号。
    bucket: usize,
    /// # 用途
    /// 小于所属桶长的已验证桶内偏移。
    entry: usize,
    /// # 用途
    /// 由桶编号推导并缓存的正元素数。
    len: usize,
}
impl Default for Location {
    /// # 用途
    /// 返回首桶首元素的位置，不触发桶分配。
    #[inline]
    fn default() -> Self {
        Self::new(0, 0)
    }
}
impl Location {
    /// # 用途
    /// 从桶编号和桶内偏移构造位置，缓存由桶编号推导的长度。
    /// `bucket >= BUCKETS` 或 `entry >= bucket_len(bucket)` 时 panic。
    /// - `bucket`：小于 BUCKETS 的桶编号。
    /// - `entry`：小于该桶长度的元素偏移。
    #[inline]
    pub const fn new(bucket: usize, entry: usize) -> Self {
        Self::new_inner(bucket, entry)
    }
    /// # 用途
    /// 从无前缀的逻辑索引构造位置；`index > MAX_ENTRIES` 时 panic。
    /// - `index`：无前缀逻辑索引，最大 MAX_ENTRIES。
    #[inline]
    pub const fn of(index: usize) -> Self {
        Self::of_inner(index)
    }
    /// # 用途
    /// 返回已验证的桶编号，始终小于 `BUCKETS`。
    /// - `self`：已验证的位置，读取不改变状态。
    #[inline]
    pub const fn bucket_index(&self) -> usize {
        self.bucket
    }
    /// # 用途
    /// 返回桶内偏移，始终小于所属桶的长度。
    /// - `self`：已验证的位置，读取不改变状态。
    #[inline]
    pub const fn entry(&self) -> usize {
        self.entry
    }
    /// # 用途
    /// 返回所属整桶的元素数（恒为正数），不是当前位置之后的剩余长度。
    /// - `self`：已验证的位置，读取不改变状态。
    #[allow(clippy::len_without_is_empty)] // 表示所属桶容量，不是 Location 集合长度。
    #[inline]
    pub const fn len(&self) -> usize {
        self.len
    }
    /// # 用途
    /// 返回桶编号对应的元素数；`bucket >= BUCKETS` 时 panic。
    /// - `bucket`：小于 BUCKETS 的桶编号。
    pub const fn bucket_len(bucket: usize) -> usize {
        Self::bucket_len_inner(bucket)
    }
}
