use std::alloc::Layout;

/// 在一个槽位的目标地址构造元素；成功返回后该槽位必须完全初始化。
/// 参数为满足元素大小与对齐的可写槽位，不得释放存储或保留冲突引用。
/// panic 时回调负责清理当前槽位已构造的资源，不得让未完成元素逃逸。
/// 回调必须能在任意使用线程运行，不得重入同一 RawBuckets 的分配操作。
pub type RawBucketsInit = unsafe fn(*mut u8);

/// 析构一个已初始化元素；参数为该元素地址，不转移底层分配所有权。
/// 不得释放桶存储、保留元素引用或重入同一 RawBuckets。
/// 回调不得 unwind；此约束同时适用于正常销毁和初始化失败回滚。
pub type RawBucketsDrop = unsafe fn(*mut u8);

/// 目标整桶无法分配；失败不改变已发布桶，不发布未完成桶。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RawBucketsAllocError {
    /// 桶元素数乘以步长后超过 Layout 或指针偏移允许的范围。
    LayoutOverflow,
    /// 非零字节的全局分配器申请返回空指针。
    AllocationFailed,
}

/// 类型擦除的多桶对象槽；所有元素共享布局、初始化与析构规则。
/// 使用 Location 的倍增桶映射，允许稀疏分配，没有逻辑长度。
/// 已发布桶内所有槽位均初始化；地址稳定直至对象槽销毁，不返回 Rust 元素引用。
/// 首次分配串行化，读取不加锁；类型擦除后的别名和写入同步由调用方负责。
/// 构造与类型接管是 unsafe：布局相同不证明类型身份，回调必须与真实类型兼容。
pub struct RawBuckets {
    /// 桶首地址；空表示未分配，非空表示整桶已初始化并发布。
    /// 零大小元素的已分配桶也使用非空、满足对齐的标记地址。
    buckets: [std::sync::atomic::AtomicPtr<u8>; crate::raw_arr::buckets::BUCKETS],
    /// 单元素有效字节范围与对齐，不是整桶布局。
    element_layout: Layout,
    /// 相邻槽位的字节间距，为 element_layout.pad_to_align().size()；零大小时为零。
    stride: usize,
    /// 每个槽位的初始化回调，对整桶依次调用。
    init: RawBucketsInit,
    /// 可选逐元素析构回调；None 表示元素无需析构，不表示不释放存储。
    drop_element: Option<RawBucketsDrop>,
    /// 串行化所有桶的首次初始化；初始化 panic 后允许恢复中毒锁。
    lock: std::sync::Mutex<()>,
}

// 安全：构造契约保证隐藏元素为 Send，回调可跨线程运行。
unsafe impl Send for RawBuckets {}
// 安全：构造契约保证隐藏元素为 Send + Sync，裸指针写入仍需调用方独占与同步。
unsafe impl Sync for RawBuckets {}

impl RawBuckets {
    /// 创建没有任何已分配桶的类型擦除对象槽，不调用初始化或析构回调。
    /// - element_layout：单元素布局，包含大小与对齐；任意有效 Layout 均按补齐后的步长寻址。
    /// - init：逐槽初始化函数；其正常返回表示目标元素完整初始化。
    /// - drop_element：可选逐元素析构函数，仅析构元素；内存始终由容器释放。
    /// 返回保存固定布局和回调的新对象槽；构造不分配元素存储。
    /// # Safety
    /// 全部槽位必须表示同一种满足 Send + Sync 且不借用短期外部资源的元素。
    /// 布局必须足以存储该元素；对齐须满足该元素要求，回调必须匹配此布局与类型。
    /// init 须遵守 RawBucketsInit 的初始化、panic 清理、线程和不可重入要求。
    /// drop_element 为 Some 时须正确析构一个元素；为 None 时省略析构不得破坏安全不变量。
    /// 回调及元素依赖的资源须在存储的完整拥有期内有效，包括 take 移交后的元素使用与回收期；所有裸指针访问遵守别名和同步规则。
    /// drop_element 回调不得 unwind；该要求也适用于初始化失败时的回滚。
    pub unsafe fn new(
        element_layout: Layout,
        init: RawBucketsInit,
        drop_element: Option<RawBucketsDrop>,
    ) -> Self {
        unsafe { Self::new_inner(element_layout, init, drop_element) }
    }

    /// 返回对象槽的单元素布局，不改变分配状态或调用回调。
    /// - self：任意有效对象槽。
    pub fn element_layout(&self) -> Layout {
        self.element_layout_inner()
    }

    /// 返回相邻槽位的字节间距；可能大于单元素 size，零大小元素为零。
    /// - self：任意有效对象槽；只读取元数据。
    pub fn stride(&self) -> usize {
        self.stride_inner()
    }

    /// 返回初始化回调的副本，不调用回调、不改变分配状态。
    /// - self：有效对象槽；take 前后返回相同回调。
    /// 调用返回的 unsafe 函数时，目标槽位须满足 RawBucketsInit 的全部条件，
    /// 不得在仍已初始化的元素上重复构造或重入同一对象槽分配。
    pub fn init(&self) -> RawBucketsInit {
        self.init_inner()
    }

    /// 返回可选析构回调的副本，不调用回调、不转移任何元素所有权。
    /// - self：有效对象槽；take 前后返回相同策略，None 仅表示无需调用元素析构。
    /// 外部可保存本回调用于 take 后的逐槽回收；不得对仍由容器拥有的元素提前调用。
    /// 调用时须满足 RawBucketsDrop 的有效元素、独占访问、不释放存储及不 unwind 条件。
    pub fn drop_element(&self) -> Option<RawBucketsDrop> {
        self.drop_element_inner()
    }

    /// 获取目标元素的借用裸指针，桶未分配时返回 None；不触发分配或解引用。
    /// - self：拥有目标存储的对象槽；返回指针不延长其生命周期。
    /// - location：有效桶内位置，不要求对应桶已分配。
    /// 指针已按布局对齐，槽位已初始化；零大小元素可能共享同一地址。
    /// 仍由 self 拥有时不得释放指针、移动出未补回的元素或在 self 销毁后使用；
    /// take 转移所有权后由接管者维护生命周期，接管者回收元素或存储后指针立即失效；
    /// 解引用时调用方须选取匹配类型，并保证借用有效性、引用别名与线程同步。
    pub fn get(&self, location: &crate::raw_arr::buckets::Location) -> Option<*mut u8> {
        self.get_inner(location)
    }

    /// 确保目标整桶已初始化，返回目标元素的借用裸指针；可并发请求。
    /// - self：有效对象槽；成功后桶保持已分配，重复请求不重新初始化。
    /// - location：已验证的位置；只分配对应桶，不补齐此前未分配桶。
    /// 返回指针的生命周期、类型、别名与同步约束同 Self::get。
    /// 返回 Err 时此前桶不变，本次申请的存储已回收，目标桶未发布。
    /// init 的 panic 传播：析构此前成功初始化的元素并释放本次存储，目标桶不发布；
    /// 当前失败槽位由 init 自行清理。后续调用允许恢复中毒锁重试。
    /// 零大小元素不申请零字节内存，但仍逐槽初始化、逐槽析构并记录已分配状态。
    /// 布局溢出或分配失败返回 RawBucketsAllocError，初始化 panic 原样传播。
    /// 非零桶布局为 Layout::from_size_align(stride.checked_mul(location.len()), element_layout.align())，
    /// 乘法溢出或 Layout 校验失败返回 LayoutOverflow；分配与释放均使用全局分配器及同一精确布局。
    pub fn alloc(&self, location: &crate::raw_arr::buckets::Location) -> Result<*mut u8, RawBucketsAllocError> {
        // 设计已确认：Acquire 读取；为空则持锁复查；检查桶字节布局；申请存储；
        // 用回滚守卫记录成功初始化数量；整桶成功后移交所有权并 Release 发布；失败不发布。
        self.alloc_inner(location)
    }
}


impl RawBuckets {
    /// 将全部原始桶的所有权按桶号移交给调用方，并清空目录；self 保留布局与回调，可继续分配。
    /// - self：独占借用，调用期间无并发访问；原桶中的冲突引用须已结束。
    /// 返回数组第 i 项为桶 i 的首指针，null 表示未初始化；非空指针保留全部已初始化槽位。
    /// 与 Buckets::take 相同，不搬移元素、不申请存储、不调用初始化或析构；原容器不再回收旧桶。
    /// 返回裸指针没有自动析构能力，调用方接手逐槽析构及非零存储释放责任，不能重复回收。
    /// 桶 i 的槽数为 Location::bucket_len(i)，步长可在 take 前后用 self.stride() 取得；
    /// 精确整桶布局为 Layout::from_size_align(stride * 槽数, self.element_layout().align())。
    /// 初始化成功的非零桶保证该布局有效；调用方可用 self.drop_element() 取得析构策略，
    /// 依槽位顺序调用后，用全局 dealloc 按该精确布局释放一次；None 仅省略元素析构。
    /// ZST 不曾申请元素存储：非空指针仅记录已初始化桶，不得偏移或释放标记；
    /// 如有析构回调仍按槽数调用，不能把未申请存储误认为没有已初始化元素。
    /// 原借用裸指针的有效性改由接管者维护；回调及资源须持续有效至移交元素不再使用。
    pub fn take(&mut self) -> [*mut u8; crate::raw_arr::buckets::BUCKETS] {
        // 设计已确认：按桶号摘下指针并将原目录项置空，直接返回原指针数组；
        // 保留布局、初始化及析构回调和锁状态，不改变元素或申请任何存储。
        self.take_inner()
    }
}

impl Drop for RawBuckets {
    /// 按桶编号递增、桶内位置递增析构所有已分配元素，并按原分配布局释放非零字节存储。
    /// - self：不再允许任何裸指针访问；独占销毁所有已发布桶。
    /// None 析构回调仅省略元素析构，不省略内存释放；零大小元素也按槽位数调用回调。
    /// 析构回调按构造契约不得 unwind，回滚与正常销毁均遵守该约束。
    fn drop(&mut self) {
        // 设计已确认：每个已发布桶只接管一次；按桶号和槽位递增调用可选析构；
        // None 仅跳过元素析构，非零存储按 alloc 的精确布局释放，零大小标记不释放。
        self.drop_inner()
    }
}
