use crate::raw_arr::buckets::{
    Location, RawBuckets, RawBucketsAllocError, RawBucketsDrop, RawBucketsInit,
};
use std::alloc::{alloc, dealloc, Layout};
use std::ptr;
use std::sync::atomic::{AtomicPtr, Ordering};
use std::sync::Mutex;

/// 独占尚未发布的桶，或销毁时已从目录取走的桶。
/// initialized 只包含已成功初始化的前缀；失败槽位由初始化回调自行清理。
struct BucketStorage {
    pointer: *mut u8,
    layout: Layout,
    stride: usize,
    initialized: usize,
    drop_element: Option<RawBucketsDrop>,
}

impl BucketStorage {
    fn slot(&self, entry: usize) -> *mut u8 {
        if self.stride == 0 {
            // ZST 标记没有分配来源，不对它执行指针偏移。
            self.pointer
        } else {
            // 安全：调用方仅传入桶内位置；整桶布局已验证乘法及 isize 范围，
            // pointer 来源于该布局的全局分配，偏移始终落在桶内。
            unsafe { self.pointer.add(entry * self.stride) }
        }
    }
}

impl Drop for BucketStorage {
    fn drop(&mut self) {
        if let Some(drop_element) = self.drop_element {
            for entry in 0..self.initialized {
                // 安全：独占此桶，前缀槽位均已完整初始化；构造契约保证回调
                // 匹配元素、不释放存储且不 unwind。ZST 也逐槽调用。
                unsafe { drop_element(self.slot(entry)) };
            }
        }
        if self.layout.size() != 0 {
            // 安全：此守卫唯一拥有该全局分配，layout 为申请时的精确布局；
            // 所有需要析构的元素均已处理，零大小哨兵不进入释放路径。
            unsafe { dealloc(self.pointer, self.layout) };
        }
    }
}

impl RawBuckets {
    pub(super) fn init_inner(&self) -> RawBucketsInit {
        self.init
    }

    pub(super) fn drop_element_inner(&self) -> Option<RawBucketsDrop> {
        self.drop_element
    }

    /// RawBuckets::take 配对实现；沿用壳的原始桶所有权与目录复用契约。
    pub(super) fn take_inner(&mut self) -> [*mut u8; crate::raw_arr::buckets::BUCKETS] {
        std::array::from_fn(|index| {
            std::mem::replace(self.buckets[index].get_mut(), ptr::null_mut())
        })
    }

    /// RawBuckets::try_into_typed 配对实现；失败时保留原对象。
    /// # Safety
    /// 须满足 RawBuckets::try_into_typed 的类型身份、回调兼容、分配布局及独占接管要求。

    /// 创建固定大小的空目录，不申请元素存储。
    /// # Safety
    /// 须满足 RawBuckets::new 的全部布局、回调、生命周期及线程安全前提。
    pub(crate) unsafe fn new_inner(
        element_layout: Layout,
        init: RawBucketsInit,
        drop_element: Option<RawBucketsDrop>,
    ) -> Self {
        Self {
            buckets: std::array::from_fn(|_| AtomicPtr::new(ptr::null_mut())),
            element_layout,
            stride: element_layout.pad_to_align().size(),
            init,
            drop_element,
            lock: Mutex::new(()),
        }
    }

    pub(crate) fn element_layout_inner(&self) -> Layout {
        self.element_layout
    }

    pub(crate) fn stride_inner(&self) -> usize {
        self.stride
    }

    pub(crate) fn get_inner(&self, location: &Location) -> Option<*mut u8> {
        // 与完整初始化后的 Release 发布配对；不加锁，也不读取未发布存储。
        let pointer = self.buckets[location.bucket_index()].load(Ordering::Acquire);
        if pointer.is_null() {
            None
        } else if self.stride == 0 {
            Some(pointer)
        } else {
            // 安全：非空目录项代表完整已初始化的桶，存储保持到 self 销毁；
            // Location 保证偏移在桶内，分配时已验证整桶布局与指针范围。
            Some(unsafe { pointer.add(location.entry() * self.stride) })
        }
    }

    fn bucket_layout(&self, len: usize) -> Result<Layout, RawBucketsAllocError> {
        let size = self
            .stride
            .checked_mul(len)
            .ok_or(RawBucketsAllocError::LayoutOverflow)?;
        Layout::from_size_align(size, self.element_layout.align())
            .map_err(|_| RawBucketsAllocError::LayoutOverflow)
    }

    pub(crate) fn alloc_inner(&self, location: &Location) -> Result<*mut u8, RawBucketsAllocError> {
        if let Some(pointer) = self.get_inner(location) {
            return Ok(pointer);
        }

        // 对象槽级锁串行化首次初始化；panic 回滚结束后允许恢复中毒锁。
        // 持锁复查避免等待者再次初始化同一桶。回调按契约不得重入分配。
        let _lock = self.lock.lock().unwrap_or_else(|error| error.into_inner());
        if let Some(pointer) = self.get_inner(location) {
            return Ok(pointer);
        }

        let layout = self.bucket_layout(location.len())?;
        let pointer = if layout.size() == 0 {
            // 对齐为非零的二次幂，作为满足任意运行时对齐的非空 ZST 标记。
            // 标记从不被作为非零存储解引用、偏移或释放。
            layout.align() as *mut u8
        } else {
            // 安全：layout 已通过乘法与 Layout 范围校验，且大小非零。
            let pointer = unsafe { alloc(layout) };
            if pointer.is_null() {
                return Err(RawBucketsAllocError::AllocationFailed);
            }
            pointer
        };
        let mut storage = BucketStorage {
            pointer,
            layout,
            stride: self.stride,
            initialized: 0,
            drop_element: self.drop_element,
        };
        for entry in 0..location.len() {
            // 安全：槽位在独占、未发布的桶中，满足元素布局；回调正常返回后
            // 才计入前缀。panic 时守卫只析构此前成功的槽位并释放本次存储。
            unsafe { (self.init)(storage.slot(entry)) };
            storage.initialized += 1;
        }
        let result = storage.slot(location.entry());
        // 初始化完成后才移交唯一所有权；发布与 forget 之间没有可 panic 操作。
        self.buckets[location.bucket_index()].store(pointer, Ordering::Release);
        std::mem::forget(storage);
        Ok(result)
    }

    pub(crate) fn drop_inner(&mut self) {
        for bucket in 0..crate::raw_arr::buckets::BUCKETS {
            // &mut self 保证无并发访问；先清空目录，再由守卫唯一接管该桶。
            let pointer = std::mem::replace(self.buckets[bucket].get_mut(), ptr::null_mut());
            if pointer.is_null() {
                continue;
            }
            let len = Location::bucket_len(bucket);
            // 非空目录项只会由校验成功的分配路径发布，故精确布局可重建。
            let layout = self
                .bucket_layout(len)
                .expect("published bucket must have a valid allocation layout");
            drop(BucketStorage {
                pointer,
                layout,
                stride: self.stride,
                initialized: len,
                drop_element: self.drop_element,
            });
        }
    }
}
