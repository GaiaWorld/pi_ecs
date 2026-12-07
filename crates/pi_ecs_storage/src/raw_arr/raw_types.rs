/// 逐槽析构回调；参数是完整初始化元素地址，不得释放分配、保留引用或重入数组。
/// 直接复用 RawBucketsDrop；正常销毁和失败回滚均不得 unwind。
/// 回调及其访问的资源须能在容器允许的任意调用、回滚或销毁线程安全执行；同一回调由不同实例并发执行时须同步共享状态。
pub use crate::raw_arr::buckets::RawBucketsDrop as RawArrDrop;
/// 逐槽完整初始化回调；参数是满足元素布局的可写地址，不转移分配所有权。
/// 直接复用 RawBucketsInit；panic 时自行清理当前未完成槽位；不得重入所属数组。
/// 回调及其访问的资源须能在容器允许的任意调用或回滚线程安全执行；同一回调由不同实例并发执行时须同步共享状态。
/// 分段容器还允许同一实例共享分桶时并发初始化及失败清理；连续容器非 Sync，但 Send 允许后续调用转移线程。
pub use crate::raw_arr::buckets::RawBucketsInit as RawArrInit;
use std::alloc::{alloc, dealloc, Layout};
use std::ops::Range;
use std::ptr::NonNull;

/// Recoverable layout, allocation, and indexing errors from the local raw array.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RawArrError {
    LayoutOverflow,
    AllocationFailed,
    IndexOverflow,
    IndexOutOfBounds,
    InvalidRange,
}

/// 连续槽位段的借用描述，不拥有元素或分配；len 以槽为单位，非字节数。
/// 描述可复制，但裸指针不延长容器生命周期；解引用须遵守容器的类型、别名和同步契约。
#[derive(Debug, Clone, Copy)]
pub struct RawArrSegment {
    /// 首槽在原数组中的绝对索引。
    pub start: usize,
    /// 首槽借用地址；禁止释放或移出后不补回；ZST 可与其他槽地址相同。
    pub ptr: *mut u8,
    /// 本段完整初始化槽数，恒大于零；相邻地址差由数组 stride 决定。
    pub len: usize,
}

/// 连续主区的唯一分配所有权；无自动析构，由所属数组或准备守卫回收。
pub(crate) struct RawStorage {
    /// 唯一拥有的连续分配首址；零字节存储使用满足元素对齐的非空标记，不偏移、不释放。
    pub(crate) ptr: NonNull<u8>,
    /// 完整分配槽数，非逻辑长度或备用容量；必须与真实分配一致，不能因保留范围缩短。
    pub(crate) len: usize,
}

/// 固定元素元数据；连续数组唯一持有，分段数组仅从桶读取为临时值。
#[derive(Clone, Copy)]
pub(crate) struct RawMetadata {
    /// 单元素有效大小与对齐，须匹配真实元素及回调；分段数组的主区与桶保持一致。
    pub(crate) element_layout: Layout,
    /// 槽间字节间距，等于 element_layout.pad_to_align().size()；ZST 为零，不做指针偏移。
    pub(crate) stride: usize,
    /// 固定的逐槽初始化回调；成功才移交槽位析构责任，panic 时由回调清理当前失败槽。
    pub(crate) init: RawArrInit,
    /// 可选的逐槽析构回调，不释放分配且不得 unwind；已搬出槽不再析构，None 仅在省略析构安全时使用。
    pub(crate) drop_element: Option<RawArrDrop>,
}

impl RawMetadata {
    pub(crate) fn layout(&self, len: usize) -> Result<Layout, RawArrError> {
        let bytes = self
            .stride
            .checked_mul(len)
            .ok_or(RawArrError::LayoutOverflow)?;
        Layout::from_size_align(bytes, self.element_layout.align())
            .map_err(|_| RawArrError::LayoutOverflow)
    }
}

impl RawStorage {
    pub(crate) fn empty(element_layout: Layout) -> Self {
        Self {
            // 对齐值非零，标记永不偏移或释放。
            ptr: NonNull::new(std::ptr::without_provenance_mut(element_layout.align())).unwrap(),
            len: 0,
        }
    }

    pub(crate) fn slot(&self, stride: usize, index: usize) -> *mut u8 {
        slot(self.ptr.as_ptr(), stride, index)
    }

    /// 唯一所有者调用；保留区已 byte move，其余槽仍完整初始化；元数据须匹配原分配。
    pub(crate) unsafe fn release_except(&self, metadata: RawMetadata, retained: Range<usize>) {
        if let Some(drop_element) = metadata.drop_element {
            for index in (0..retained.start).chain(retained.end..self.len) {
                unsafe { drop_element(self.slot(metadata.stride, index)) };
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
pub(crate) fn slot(ptr: *mut u8, stride: usize, index: usize) -> *mut u8 {
    if stride == 0 {
        ptr
    } else {
        unsafe { ptr.add(index * stride) }
    }
}

/// 固定目录上界对应至多 BUCKETS + 2 个初始化空隙；不申请辅助堆内存。
pub(crate) struct PreparedStorage {
    /// 守卫唯一拥有的目标分配，len 为目标槽数；提交前可能部分未初始化，finish 后移交完整主区所有权。
    storage: RawStorage,
    /// 准备期间独立持有的元数据副本，匹配目标分配；回滚不借用原数组，也不延长 self 借用。
    metadata: RawMetadata,
    /// 递增且互不重叠的初始化范围，仅记录 init 成功槽；预留搬入槽不登记，回滚只析构已登记槽。
    initialized: [Range<usize>; crate::raw_arr::buckets::BUCKETS + 2],
    /// initialized 的有效前缀长度，不超过目录容量；当前范围先占位，再逐槽推进其完成端点。
    count: usize,
}

impl PreparedStorage {
    pub(crate) fn new(metadata: RawMetadata, len: usize) -> Result<Self, RawArrError> {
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
    pub(crate) fn initialize(&mut self, range: Range<usize>) {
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
    pub(crate) unsafe fn move_from(
        &self,
        source: *mut u8,
        source_index: usize,
        target: usize,
        len: usize,
    ) {
        if self.metadata.stride != 0 && len != 0 {
            unsafe {
                std::ptr::copy_nonoverlapping(
                    slot(source, self.metadata.stride, source_index),
                    self.storage.slot(self.metadata.stride, target),
                    len * self.metadata.stride,
                )
            };
        }
    }

    pub(crate) fn finish(self) -> RawStorage {
        let owner = std::mem::ManuallyDrop::new(self);
        unsafe { std::ptr::read(&owner.storage) }
    }
}

impl Drop for PreparedStorage {
    fn drop(&mut self) {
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

pub(crate) fn settle_target(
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
