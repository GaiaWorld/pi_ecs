#[path = "raw_iter_inner.rs"]
mod inner;
use crate::raw_arr::{RawArrSegment, SegmentedRawArr};
/// 跳过未分配桶，非分配快照的借用槽迭代器；递增绝对索引，不分配、不调用回调。
/// 持有容器共享借用直至迭代结束；返回裸指针不延长该生命周期，禁止释放或违约解引用。
pub struct SegmentedRawIter<'a> {
    /// # 用途
    /// 提供真实布局和当前发布状态的容器借用，不接管任何元素或分配。
    pub(crate) owner: &'a SegmentedRawArr,
    /// # 用途
    /// 下一个待扫描的绝对索引，成功 next 或跳过空桶时前进。
    pub(crate) next: usize,
    /// # 用途
    /// 已校验/裁剪的绝对半开结束索引；不把未分配桶提前缓存为快照。
    pub(crate) end: usize,
}
impl Iterator for SegmentedRawIter<'_> {
    type Item = (usize, *mut u8);
    /// 推进到下一个完整初始化槽，耗尽返回 None；不改变容器或调用回调。
    /// 每到新桶读取当前发布状态，跳过空桶；并发新增桶可能可见。
    fn next(&mut self) -> Option<Self::Item> {
        self.next_impl()
    }
}
/// 跳过未分配桶，非分配快照的借用段迭代器；递增绝对索引，不分配、不调用回调。
/// 持有容器共享借用直至迭代结束；返回裸指针不延长该生命周期，禁止释放或违约解引用。
pub struct SegmentedRawSegments<'a> {
    /// # 用途
    /// 提供真实布局和当前发布状态的容器借用，不接管任何元素或分配。
    pub(crate) owner: &'a SegmentedRawArr,
    /// # 用途
    /// 下一个待扫描的绝对索引，成功 next 或跳过空桶时前进。
    pub(crate) next: usize,
    /// # 用途
    /// 已校验/裁剪的绝对半开结束索引；不把未分配桶提前缓存为快照。
    pub(crate) end: usize,
}
impl Iterator for SegmentedRawSegments<'_> {
    type Item = RawArrSegment;
    /// 推进到下一个完整初始化非空段，耗尽返回 None；不改变容器或调用回调。
    /// 每到新桶读取当前发布状态，跳过空桶；并发新增桶可能可见。
    fn next(&mut self) -> Option<Self::Item> {
        self.next_impl()
    }
}
