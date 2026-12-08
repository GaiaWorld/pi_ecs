/// 逐槽析构回调；参数是完整初始化元素地址，不得释放分配、保留引用或重入数组。
/// 直接复用 RawBucketsDrop；正常销毁和失败回滚均不得 unwind。
/// 回调及其访问的资源须能在容器允许的任意调用、回滚或销毁线程安全执行；同一回调由不同实例并发执行时须同步共享状态。
pub use crate::raw_arr::buckets::RawBucketsDrop as RawArrDrop;
/// 逐槽完整初始化回调；参数是满足元素布局的可写地址，不转移分配所有权。
/// 直接复用 RawBucketsInit；panic 时自行清理当前未完成槽位；不得重入所属数组。
/// 回调及其访问的资源须能在容器允许的任意调用或回滚线程安全执行；同一回调由不同实例并发执行时须同步共享状态。
/// 分段容器还允许同一实例共享分桶时并发初始化及失败清理；连续容器非 Sync，但 Send 允许后续调用转移线程。
pub use crate::raw_arr::buckets::RawBucketsInit as RawArrInit;
#[path = "raw_types_inner.rs"]
mod raw_types_inner;
use std::alloc::Layout;
use std::ops::Range;
use std::ptr::NonNull;

/// # 用途
/// 裸数组的布局、分配和索引错误。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RawArrError {
    /// # 用途
    /// 元素布局或总字节数无法表示。
    LayoutOverflow,
    /// # 用途
    /// 分配器未能提供所需内存。
    AllocationFailed,
    /// # 用途
    /// 槽数或索引运算溢出。
    IndexOverflow,
    /// # 用途
    /// 单个索引超出允许范围。
    IndexOutOfBounds,
    /// # 用途
    /// 半开范围反向或越界。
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
    /// # 用途
    /// 计算 len 个槽的布局；字节数或对齐不满足分配约束时返回 LayoutOverflow。
    pub(crate) fn layout(&self, len: usize) -> Result<Layout, RawArrError> {
        self.layout_inner(len)
    }
}

impl RawStorage {
    /// # 用途
    /// 以 element_layout 的对齐要求构造零槽标记，不分配内存。
    pub(crate) fn empty(element_layout: Layout) -> Self {
        Self::empty_inner(element_layout)
    }

    /// # 用途
    /// 取得已验证 index 的槽地址，stride 为真实布局的槽间字节距。
    pub(crate) fn slot(&self, stride: usize, index: usize) -> *mut u8 {
        self.slot_inner(stride, index)
    }

    /// # 用途
    /// 析构 retained 之外的槽，再释放原分配；metadata 用于计算布局和调用析构。
    /// # Safety
    /// 仅唯一所有者调用一次；retained 已按字节移出，其余槽仍完整初始化，metadata 匹配原分配。
    pub(crate) unsafe fn release_except(&self, metadata: RawMetadata, retained: Range<usize>) {
        unsafe { self.release_except_inner(metadata, retained) }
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
    /// # 用途
    /// 按 metadata 分配 len 个目标槽并接管分配；布局无效或分配失败返回错误。
    pub(crate) fn new(metadata: RawMetadata, len: usize) -> Result<Self, RawArrError> {
        Self::new_inner(metadata, len)
    }

    /// # 用途
    /// 初始化递增、不重叠的空隙 range；每槽成功后才登记，失败槽由回调清理。
    pub(crate) fn initialize(&mut self, range: Range<usize>) {
        self.initialize_inner(range)
    }

    /// # 用途
    /// 全部空隙初始化完成后，从 source 的 source_index 搬 len 个槽到 target；不调用回调或分配。
    /// # Safety
    /// 两段须互不重叠并处于同一元素布局的有效分配内；源槽已初始化、目标槽未初始化。
    /// 调用者独占两段，并在提交后不再读取或析构已移出的源槽。
    pub(crate) unsafe fn move_from(
        &self,
        source: *mut u8,
        source_index: usize,
        target: usize,
        len: usize,
    ) {
        unsafe { self.move_from_inner(source, source_index, target, len) }
    }

    /// # 用途
    /// 提交已完整填充的目标主区，移交分配所有权并取消守卫回滚。
    pub(crate) fn finish(self) -> RawStorage {
        self.finish_inner()
    }
}

impl Drop for PreparedStorage {
    /// # 用途
    /// 未提交时只析构已登记的槽，随后释放目标分配。
    fn drop(&mut self) {
        self.drop_inner()
    }
}

/// # 用途
/// 验证 range 在 len 内，并按保留槽数与 additional 算出目标槽数；至少保留 old_len 个槽。
pub(crate) fn settle_target(
    range: &Range<usize>,
    len: usize,
    additional: usize,
    old_len: usize,
) -> Result<usize, RawArrError> {
    raw_types_inner::settle_target_inner(range, len, additional, old_len)
}
