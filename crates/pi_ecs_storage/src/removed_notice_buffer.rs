//! 配对存放 Removed 通知头和擦除旧值；不执行组件析构。
#[path = "removed_notice_buffer_inner.rs"]
mod removed_notice_buffer_inner;
use crate::{
    ptr::{OwningPtr, Ptr},
    raw_vec_deque::RawVecDeque,
};
use pi_ecs_types::{
    change_detection::ChangeTick,
    entity::Entity,
    notification::{NoticeHeader, NoticeSequence},
};
use std::{alloc::Layout, collections::VecDeque};

/// # 用途
/// 通知头和旧值按同一索引保存，移出的旧值由调用者负责释放。
pub struct RemovedNoticeBuffer {
    /// # 用途
    /// 按序号存放通知头，与 values 等长。
    headers: VecDeque<NoticeHeader>,
    /// # 用途
    /// 以擦除布局保存与通知头一一对应的旧值。
    values: RawVecDeque,
    /// # 用途
    /// 下一次追加使用的序号；只在成对写入后推进。
    end: NoticeSequence,
}

// SAFETY: construction and append require Send + Sync erased values. Shared
// access returns only read pointers; mutation requires an exclusive borrow.
unsafe impl Send for RemovedNoticeBuffer {}
unsafe impl Sync for RemovedNoticeBuffer {}

impl RemovedNoticeBuffer {
    /// # 用途
    /// 创建从指定序号开始的空缓冲。
    ///
    /// # Safety
    /// 布局对应可字节搬移的 Send + Sync 类型；调用者负责移出并释放所有旧值。
    pub unsafe fn new(layout: Layout, start: NoticeSequence) -> Self {
        unsafe { Self::new_inner(layout, start) }
    }

    /// # 用途
    /// 返回下一次追加使用的序号。
    pub fn end(&self) -> NoticeSequence {
        self.end
    }

    /// # 用途
    /// 返回最旧通知的序号；为空时等于尾界。
    pub fn first(&self) -> NoticeSequence {
        self.first_inner()
    }

    /// # 用途
    /// 返回尚未移出的通知数。
    pub fn len(&self) -> usize {
        self.headers.len()
    }

    /// # 用途
    /// 检查是否没有可读通知。
    pub fn is_empty(&self) -> bool {
        self.headers.is_empty()
    }

    /// # 用途
    /// 以 entity 和 tick 记录被移除组件；头和值都安装后才推进尾界。
    ///
    /// # Safety
    /// value 必须是构造时约定的 Send + Sync 类型，且在移入期间有效、与缓冲不别名。
    pub unsafe fn append(
        &mut self,
        entity: Entity,
        tick: ChangeTick,
        value: OwningPtr<'_>,
    ) -> NoticeSequence {
        unsafe { self.append_inner(entity, tick, value) }
    }

    /// # 用途
    /// 共享借用 sequence 对应的通知头和旧值；序号不在缓冲区时返回 None。
    pub fn get(&self, sequence: NoticeSequence) -> Option<(NoticeHeader, Ptr<'_>)> {
        self.get_inner(sequence)
    }

    /// # 用途
    /// 成对移出队首，只有序号小于 end 时才移出。值的释放责任交给调用者。
    pub fn pop_before(&mut self, end: NoticeSequence) -> Option<OwningPtr<'_>> {
        self.pop_before_inner(end)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::ManuallyDrop;

    #[test]
    fn reclaiming_a_prefix_preserves_the_remaining_pairs_and_sequence() {
        let mut buffer =
            unsafe { RemovedNoticeBuffer::new(Layout::new::<u32>(), NoticeSequence(7)) };
        for n in 0..32u32 {
            let mut value = ManuallyDrop::new(n);
            unsafe {
                buffer.append(
                    Entity::default(),
                    ChangeTick::new(std::num::NonZeroU32::new(n + 1).unwrap()),
                    OwningPtr::from_raw(std::ptr::NonNull::from(&mut *value).cast()),
                );
            }
        }
        for n in 0..20 {
            let value = buffer.pop_before(NoticeSequence(27)).unwrap();
            assert_eq!(unsafe { value.read::<u32>() }, n);
        }
        assert!(buffer.pop_before(NoticeSequence(27)).is_none());
        assert!(buffer.get(NoticeSequence(26)).is_none());
        for n in 32..48u32 {
            let mut value = ManuallyDrop::new(n);
            unsafe {
                buffer.append(
                    Entity::default(),
                    ChangeTick::new(std::num::NonZeroU32::new(n + 1).unwrap()),
                    OwningPtr::from_raw(std::ptr::NonNull::from(&mut *value).cast()),
                );
            }
        }
        for n in 20..48u32 {
            let sequence = NoticeSequence(7 + u64::from(n));
            let (header, value) = buffer.get(sequence).unwrap();
            assert_eq!(header.sequence, sequence);
            assert_eq!(header.tick.get(), n + 1);
            assert_eq!(unsafe { *value.as_ref::<u32>() }, n);
            let value = buffer.pop_before(buffer.end()).unwrap();
            assert_eq!(unsafe { value.read::<u32>() }, n);
        }
        assert_eq!(buffer.first(), NoticeSequence(55));
        assert_eq!(buffer.end(), NoticeSequence(55));
    }
}
