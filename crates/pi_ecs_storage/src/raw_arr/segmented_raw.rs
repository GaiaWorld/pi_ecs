#[path = "segmented_raw_inner.rs"]
mod inner;
use crate::raw_arr::raw_iter::{SegmentedRawIter, SegmentedRawSegments};
use crate::raw_arr::raw_types::{RawArrDrop, RawArrError, RawArrInit, RawStorage};
use std::alloc::Layout;
use std::ops::Range;
/// 运行时布局的连续主区与稳定地址稀疏桶数组，无逻辑长度，所有可访问槽位完整初始化。
/// 元素必须可按字节移动且非 Pin；不支持依赖固定地址的自引用值。
/// 裸指针不产生元素引用；解引用方负责真实类型、生命周期、别名与同步，禁止释放或遗留未初始化槽。
/// 回调不可重入同一数组，析构回调在正常路径和回滚时均不得 unwind。
pub struct SegmentedRawArr {
    // 主区唯一分配指针和完整分配槽数；布局、stride、回调仅从 buckets 读取。
    pub(crate) storage: RawStorage,
    // 相对 storage.len 寻址的完整初始化稀疏桶；唯一持有固定元数据，桶增长不移动已有槽。
    pub(crate) buckets: crate::raw_arr::buckets::RawBuckets,
}
// 构造前提保证擦除后的元素可在线程间转移；所有权始终唯一。
unsafe impl Send for SegmentedRawArr {}
// 构造前提保证元素 Send + Sync，桶发布由 RawBuckets 同步；指针写入仍须外部同步。
unsafe impl Sync for SegmentedRawArr {}
impl SegmentedRawArr {
    pub(crate) fn has_segmented_buckets(&self) -> bool {
        let start = self.contiguous_len();
        let end = start.saturating_add(crate::raw_arr::buckets::MAX_ENTRIES + 1);
        self.segments(start..end).next().is_some()
    }

    /// 创建零槽空数组，不申请元素存储、不调用回调。
    /// 参数 element_layout 是单元素有效大小和对齐；init 完整构造一个槽；drop_element 可选且只析构元素。
    /// 返回固定布局和回调的唯一所有者；ZST 仍只有有限个已初始化槽。
    /// # Safety
    /// 所有槽必须是真实同种、Send + Sync 且资源在数组生存期有效的元素，布局和回调须匹配。
    /// init 正常返回须完整初始化，panic 时自行清理当前失败槽；此前成功槽由容器回滚。
    /// drop_element 不得 unwind；None 仅用于省略析构仍安全的元素；所有回调禁止重入同一数组。
    /// init、drop_element 及其访问的资源须能在容器允许的任意调用、回滚或销毁线程安全执行。
    /// 本容器允许跨线程转移及共享分桶并发初始化/回滚；同一回调由不同实例并发执行时须同步共享状态。
    /// 元素允许 byte move，不保证 Pin；所有裸指针访问遵守本类型契约。
    pub unsafe fn new(
        element_layout: Layout,
        init: RawArrInit,
        drop_element: Option<RawArrDrop>,
    ) -> Self {
        unsafe { Self::new_impl(element_layout, init, drop_element) }
    }
    /// 参数 element_layout、init、drop_element 含义及安全前提同 Self::new；capacity 为精确连续初始化槽数。
    /// 返回主区恰有 capacity 槽的数组，桶为空；ZST 不申请零字节内存但逐槽初始化。
    /// # Errors
    /// LayoutOverflow 或 AllocationFailed：回收临时资源，不返回部分数组。
    /// # Panics
    /// init panic 传播，回收此前完成槽及分配；当前失败槽由 init 自行清理，外部副作用不回滚。
    /// # Safety
    /// 必须满足 Self::new 的全部元素、回调、生命周期及线程前提。
    pub unsafe fn with_capacity(
        element_layout: Layout,
        init: RawArrInit,
        drop_element: Option<RawArrDrop>,
        capacity: usize,
    ) -> Result<Self, RawArrError> {
        // 设计已确认：校验精确 Layout；申请目标存储；守卫记录已初始化槽。
        // 依次调用 init，全部成功才移交唯一所有权；失败清理已完成槽并按原布局释放。
        unsafe { Self::with_capacity_impl(element_layout, init, drop_element, capacity) }
    }
    /// 返回单元素有效 Layout（非整区布局），只读，不分配、不调用回调。
    pub fn element_layout(&self) -> Layout {
        self.element_layout_impl()
    }
    /// 返回槽间字节间距，为补齐对齐后的元素大小；ZST 为零，只读无副作用。
    pub fn stride(&self) -> usize {
        self.stride_impl()
    }
    /// 返回主区完整初始化槽数，不是逻辑长度或分配器容量；ZST 亦为有限值，只读。
    pub fn contiguous_len(&self) -> usize {
        self.contiguous_len_impl()
    }
    /// 参数 index 是绝对索引；已初始化则返回借用裸指针，未分配桶或超限返回 None。
    /// 不分配、不创建元素引用；不得释放或超出数组生命周期使用，解引用遵守本类型契约。
    /// 桶增长不使旧地址失效；整理、清理、析构使旧地址失效。
    pub fn get(&self, index: usize) -> Option<*mut u8> {
        self.get_impl(index)
    }
    /// 参数 index 是绝对索引；独占确保目标槽已初始化并返回借用裸指针；已有值不重新初始化。
    /// 指针使用契约同 Self::get；仅初始化目标整桶，不补之前空桶。
    /// # Errors
    /// 索引溢出或桶超限、布局溢出、分配失败返回对应 RawArrError；self 及旧地址不变。
    /// # Panics
    /// init panic 原样传播；清理准备区，原容器不变，回调外部副作用不回滚。
    pub fn alloc(&mut self, index: usize) -> Result<*mut u8, RawArrError> {
        self.alloc_impl(index)
    }
    /// 参数 index 是绝对索引；返回完整初始化槽的借用裸指针，不创建元素引用。
    /// 已分配则不调用 init；指针使用、错误及初始化 panic 后状态同 Self::alloc。
    pub fn load_alloc_ptr(&self, index: usize) -> Result<*mut u8, RawArrError> {
        // 设计已确认：主区命中直接定位；否则校验桶偏移，调用 RawBuckets::alloc，映射其布局/分配错误。
        // 仅发布完整初始化桶，失败不发布；共享桶增长保持原有元素地址，允许并发请求。
        self.load_alloc_ptr_impl(index)
    }
    /// 参数 range 为绝对半开范围；返回受 self 借用约束的具名迭代器，递增产出 (绝对索引, 借用指针)。
    /// 不分配、不调用回调，指针使用同 Self::get；跳过空桶，非快照：尚未访问桶的新发布可能可见。
    /// # Panics
    /// 反向范围以 reversed range panic，self 不变。range.end.saturating_sub(contiguous_len) > crate::raw_arr::buckets::MAX_ENTRIES + 1 时以 exceeded maximum range panic。
    pub fn slice(&self, range: Range<usize>) -> SegmentedRawIter<'_> {
        self.slice_impl(range)
    }
    /// 参数 range、范围校验及 panic 同 Self::slice；递增返回非空 RawArrSegment（start/ptr/len，以槽计）。
    /// 迭代器借用绑定 self；不分配、不调用回调；跳空桶且非快照；裸指针使用同 Self::get。
    pub fn segments(&self, range: Range<usize>) -> SegmentedRawSegments<'_> {
        self.segments_impl(range)
    }
    /// 参数 range 为保留绝对范围，len 为调用方上界，要求 start <= end <= len；additional 为保留后额外初始化槽数。
    /// 保留范围平移到零，未分配空隙初始化；目标下限 max(旧主区槽数, range.len() + additional)。
    /// 原主区范围外尾部重新初始化，范围外旧元素析构；提交后桶清空；无逻辑长度，不保证回调副作用幂等。
    /// # Errors
    /// InvalidRange、IndexOverflow、IndexOutOfBounds（range.end 超出分段可寻址范围）、LayoutOverflow、AllocationFailed：准备失败保留原容器和地址。
    /// # Panics
    /// init panic 传播，原容器不变；仅清理临时已初始化槽，外部副作用不回滚。提交期 drop 不得 unwind。
    pub fn remain_settle(
        &mut self,
        range: Range<usize>,
        len: usize,
        additional: usize,
    ) -> Result<(), RawArrError> {
        // 设计已确认：整理/清理 prepare-commit 的唯一主体（清理以空保留区、len 作为额外目标基数）。
        // 先校验范围、索引和目标下限、精确分配布局，不接管旧元素。
        // 准备目标分配与搬移映射；保留的已分配源槽对应目标先不初始化。
        // 只初始化空隙及尾部，以守卫记录非连续完成槽；panic/Err 清理临时区，旧所有者和地址不变。
        // 全部准备完成后才提交：用 RawBuckets::take 摘取整桶所有权并清空目录，不再分配或调用 init。
        // 按桶号与 Location::bucket_len 识别槽数；逐保留源槽 byte move 一次，源不再析构，非 Pin。
        // 析构所有未保留源槽，按各自精确 Layout 释放旧非零分配；ZST 只转移槽数及逐槽析构责任。
        // 安装完整初始化新主区并清空桶，解除临时守卫，旧指针失效；提交中回调禁止 unwind 和重入。
        self.remain_settle_impl(range, len, additional)
    }
    /// 参数 len 是保留上界，additional 为额外初始化槽下限；映射 Self::remain_settle(0..len, len, additional)。
    /// 返回 Result；错误、panic、准备回滚和提交副作用同该方法，原尾部重新初始化，不承诺幂等。
    pub fn settle(&mut self, len: usize, additional: usize) -> Result<(), RawArrError> {
        self.settle_impl(len, additional)
    }
    /// 参数 len、additional 均为槽数；不保留任何旧元素，目标下限 max(旧主区槽数, len + additional)。
    /// 返回 Result；使用 Self::remain_settle 的准备-提交协议，仅保留映射为空且目标基数为 len。
    /// # Errors
    /// IndexOverflow、LayoutOverflow、AllocationFailed：原容器不变。init panic 同样保留原容器，外部副作用不回滚。
    /// 成功析构全部旧槽、重建完整初始化主区并清空桶，旧指针失效；不幂等，drop 禁止 unwind/重入。
    pub fn clear(&mut self, len: usize, additional: usize) -> Result<(), RawArrError> {
        self.clear_impl(len, additional)
    }
}
impl Drop for SegmentedRawArr {
    /// 独占销毁全部已初始化槽并释放精确分配；调用前结束一切外部访问。
    /// None 只跳过元素析构，ZST 仍逐槽析构而不释放标记；回调不得 unwind 或重入。
    fn drop(&mut self) {
        // 设计已确认：主区按槽递增析构并按原 Layout 释放；随后 RawBuckets 正常析构桶。
        self.drop_impl()
    }
}
