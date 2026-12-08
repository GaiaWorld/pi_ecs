use super::{PreparedStorage, RawArrError, RawMetadata, RawStorage};
use std::{
    alloc::{alloc, dealloc, Layout},
    ops::Range,
    ptr::NonNull,
};

impl RawMetadata {
    pub(super) fn layout_inner(&self, len: usize) -> Result<Layout, RawArrError> {
        let bytes = self
            .stride
            .checked_mul(len)
            .ok_or(RawArrError::LayoutOverflow)?;
        Layout::from_size_align(bytes, self.element_layout.align())
            .map_err(|_| RawArrError::LayoutOverflow)
    }
}

impl RawStorage {
    pub(super) fn empty_inner(element_layout: Layout) -> Self {
        Self {
            // 对齐值非零，标记永不偏移或释放。
            ptr: NonNull::new(std::ptr::without_provenance_mut(element_layout.align())).unwrap(),
            len: 0,
        }
    }

    pub(super) fn slot_inner(&self, stride: usize, index: usize) -> *mut u8 {
        slot_inner(self.ptr.as_ptr(), stride, index)
    }

    /// 唯一所有者调用；保留区已 byte move，其余槽仍完整初始化；元数据须匹配原分配。
    pub(super) unsafe fn release_except_inner(
        &self,
        metadata: RawMetadata,
        retained: Range<usize>,
    ) {
        if let Some(drop_element) = metadata.drop_element {
            for index in (0..retained.start).chain(retained.end..self.len) {
                unsafe { drop_element(self.slot_inner(metadata.stride, index)) };
            }
        }
        let layout = metadata
            .layout(self.len)
            .expect("owned storage layout is valid");
        if layout.size() != 0 {
            unsafe { dealloc(self.ptr.as_ptr(), layout) };
        }
    }
}

/// 调用者保证 index 位于已验证布局内；ZST 不做任何指针运算。
fn slot_inner(ptr: *mut u8, stride: usize, index: usize) -> *mut u8 {
    if stride == 0 {
        ptr
    } else {
        unsafe { ptr.add(index * stride) }
    }
}

impl PreparedStorage {
    pub(super) fn new_inner(metadata: RawMetadata, len: usize) -> Result<Self, RawArrError> {
        let layout = metadata.layout(len)?;
        let ptr = if layout.size() == 0 {
            NonNull::new(std::ptr::without_provenance_mut(layout.align())).unwrap()
        } else {
            NonNull::new(unsafe { alloc(layout) }).ok_or(RawArrError::AllocationFailed)?
        };
        Ok(Self {
            storage: RawStorage { ptr, len },
            metadata,
            initialized: std::array::from_fn(|_| 0..0),
            count: 0,
        })
    }

    /// 单次递增、不重叠的空隙；每槽成功后才登记，失败槽由回调清理。
    pub(super) fn initialize_inner(&mut self, range: Range<usize>) {
        if range.is_empty() {
            return;
        }
        let entry = self.count;
        self.initialized[entry] = range.start..range.start;
        self.count += 1;
        for index in range {
            unsafe { (self.metadata.init)(self.storage.slot(self.metadata.stride, index)) };
            self.initialized[entry].end = index + 1;
        }
    }

    /// 全部空隙初始化完成后，独占提交保留源区；不调用回调或申请内存。
    pub(super) unsafe fn move_from_inner(
        &self,
        source: *mut u8,
        source_index: usize,
        target: usize,
        len: usize,
    ) {
        if self.metadata.stride != 0 && len != 0 {
            unsafe {
                std::ptr::copy_nonoverlapping(
                    slot_inner(source, self.metadata.stride, source_index),
                    self.storage.slot(self.metadata.stride, target),
                    len * self.metadata.stride,
                )
            };
        }
    }

    pub(super) fn finish_inner(self) -> RawStorage {
        let owner = std::mem::ManuallyDrop::new(self);
        unsafe { std::ptr::read(&owner.storage) }
    }
}

impl PreparedStorage {
    pub(super) fn drop_inner(&mut self) {
        if let Some(drop_element) = self.metadata.drop_element {
            for range in &self.initialized[..self.count] {
                for index in range.clone() {
                    unsafe { drop_element(self.storage.slot(self.metadata.stride, index)) };
                }
            }
        }
        let layout = self
            .metadata
            .layout(self.storage.len)
            .expect("prepared layout is valid");
        if layout.size() != 0 {
            unsafe { dealloc(self.storage.ptr.as_ptr(), layout) };
        }
    }
}

pub(super) fn settle_target_inner(
    range: &Range<usize>,
    len: usize,
    additional: usize,
    old_len: usize,
) -> Result<usize, RawArrError> {
    if range.start > range.end || range.end > len {
        return Err(RawArrError::InvalidRange);
    }
    Ok((range.end - range.start)
        .checked_add(additional)
        .ok_or(RawArrError::IndexOverflow)?
        .max(old_len))
}
