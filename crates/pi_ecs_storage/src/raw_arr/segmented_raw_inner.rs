use super::*;
use crate::raw_arr::buckets::{Location, MAX_ENTRIES, SKIP};
use crate::raw_arr::raw_types::{settle_target, PreparedStorage, RawMetadata};

impl SegmentedRawArr {
    pub(super) fn has_segmented_buckets_impl(&self) -> bool {
        let start = self.contiguous_len();
        let end = start.saturating_add(MAX_ENTRIES + 1);
        self.segments(start..end).next().is_some()
    }

    /// 仅从桶的唯一元数据源读取临时副本，不持久保存或借用 self。
    fn metadata(&self) -> RawMetadata {
        RawMetadata {
            element_layout: self.buckets.element_layout(),
            stride: self.buckets.stride(),
            init: self.buckets.init(),
            drop_element: self.buckets.drop_element(),
        }
    }
    pub(super) unsafe fn new_impl(
        element_layout: Layout,
        init: RawArrInit,
        drop_element: Option<RawArrDrop>,
    ) -> Self {
        Self {
            storage: RawStorage::empty(element_layout),
            buckets: unsafe {
                crate::raw_arr::buckets::RawBuckets::new(element_layout, init, drop_element)
            },
        }
    }
    pub(super) unsafe fn with_capacity_impl(
        element_layout: Layout,
        init: RawArrInit,
        drop_element: Option<RawArrDrop>,
        capacity: usize,
    ) -> Result<Self, RawArrError> {
        let mut result = unsafe { Self::new_impl(element_layout, init, drop_element) };
        let mut prepared = PreparedStorage::new(result.metadata(), capacity)?;
        prepared.initialize(0..capacity);
        result.storage = prepared.finish();
        Ok(result)
    }
    pub(super) fn element_layout_impl(&self) -> Layout {
        self.buckets.element_layout()
    }
    pub(super) fn stride_impl(&self) -> usize {
        self.buckets.stride()
    }
    pub(super) fn contiguous_len_impl(&self) -> usize {
        self.storage.len
    }
    pub(super) fn get_impl(&self, index: usize) -> Option<*mut u8> {
        if index < self.storage.len {
            return Some(self.storage.slot(self.stride(), index));
        }
        let offset = index - self.storage.len;
        if offset > MAX_ENTRIES {
            return None;
        }
        self.buckets.get(&Location::of(offset))
    }
    pub(super) fn alloc_impl(&mut self, index: usize) -> Result<*mut u8, RawArrError> {
        self.load_alloc_ptr_impl(index)
    }
    pub(super) fn load_alloc_ptr_impl(&self, index: usize) -> Result<*mut u8, RawArrError> {
        index.checked_add(1).ok_or(RawArrError::IndexOverflow)?;
        if index < self.storage.len {
            return Ok(self.storage.slot(self.stride(), index));
        }
        let offset = index - self.storage.len;
        if offset > MAX_ENTRIES {
            return Err(RawArrError::IndexOutOfBounds);
        }
        self.buckets
            .alloc(&Location::of(offset))
            .map_err(|error| match error {
                crate::raw_arr::buckets::RawBucketsAllocError::LayoutOverflow => {
                    RawArrError::LayoutOverflow
                }
                crate::raw_arr::buckets::RawBucketsAllocError::AllocationFailed => {
                    RawArrError::AllocationFailed
                }
            })
    }
    pub(super) fn slice_impl(&self, range: Range<usize>) -> SegmentedRawIter<'_> {
        self.validate_iteration(&range);
        SegmentedRawIter {
            owner: self,
            next: range.start,
            end: range.end,
        }
    }
    pub(super) fn segments_impl(&self, range: Range<usize>) -> SegmentedRawSegments<'_> {
        self.validate_iteration(&range);
        SegmentedRawSegments {
            owner: self,
            next: range.start,
            end: range.end,
        }
    }
    fn validate_iteration(&self, range: &Range<usize>) {
        assert!(range.start <= range.end, "reversed range");
        assert!(
            range.end.saturating_sub(self.storage.len) <= MAX_ENTRIES + 1,
            "exceeded maximum range"
        );
    }
    pub(super) fn remain_settle_impl(
        &mut self,
        range: Range<usize>,
        len: usize,
        additional: usize,
    ) -> Result<(), RawArrError> {
        let target = settle_target(&range, len, additional, self.storage.len)?;
        if range.end.saturating_sub(self.storage.len) > MAX_ENTRIES + 1 {
            return Err(RawArrError::IndexOutOfBounds);
        }
        let mut prepared = PreparedStorage::new(self.metadata(), target)?;
        let mut cursor = 0;
        // 独占 self 排除了目录变化；只借用源槽，不提前转移所有权。
        for segment in self.segments(range.clone()) {
            let destination = segment.start - range.start;
            prepared.initialize(cursor..destination);
            cursor = destination + segment.len;
        }
        prepared.initialize(cursor..target);
        self.commit(prepared, range);
        Ok(())
    }
    /// 准备已完成；以下仅搬移、析构和释放，不分配、不初始化。
    fn commit(&mut self, prepared: PreparedStorage, range: Range<usize>) {
        let metadata = self.metadata();
        let prefix_len = self.storage.len;
        let left = range.start.min(prefix_len);
        let right = range.end.min(prefix_len);
        if left < right {
            unsafe {
                prepared.move_from(
                    self.storage.ptr.as_ptr(),
                    left,
                    left - range.start,
                    right - left,
                )
            };
        }
        unsafe { self.storage.release_except(metadata, left..right) };
        for (bucket, ptr) in self.buckets.take().into_iter().enumerate() {
            if ptr.is_null() {
                continue;
            }
            let count = Location::bucket_len(bucket);
            // 超过 usize 尾部的桶槽仍拥有析构责任，但不属于可表达的保留范围。
            let start = prefix_len.checked_add(count - SKIP);
            let (left, right) = match start {
                Some(start) => (
                    range.start.saturating_sub(start).min(count),
                    range.end.saturating_sub(start).min(count),
                ),
                None => (0, 0),
            };
            if left < right {
                let start = start.expect("retained bucket start is representable");
                let destination = if start >= range.start {
                    start - range.start + left
                } else {
                    left - (range.start - start)
                };
                unsafe { prepared.move_from(ptr, left, destination, right - left) };
            }
            let owned = RawStorage {
                ptr: std::ptr::NonNull::new(ptr).unwrap(),
                len: count,
            };
            unsafe { owned.release_except(metadata, left..right) };
        }
        self.storage = prepared.finish();
    }
    pub(super) fn settle_impl(&mut self, len: usize, additional: usize) -> Result<(), RawArrError> {
        self.remain_settle_impl(0..len, len, additional)
    }
    pub(super) fn clear_impl(&mut self, len: usize, additional: usize) -> Result<(), RawArrError> {
        let target = len
            .checked_add(additional)
            .ok_or(RawArrError::IndexOverflow)?
            .max(self.storage.len);
        let mut prepared = PreparedStorage::new(self.metadata(), target)?;
        prepared.initialize(0..target);
        self.commit(prepared, 0..0);
        Ok(())
    }
    pub(super) fn drop_impl(&mut self) {
        unsafe { self.storage.release_except(self.metadata(), 0..0) };
    }
}
