//! 配对存放 Removed 通知头和擦除旧值；不执行组件析构。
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

pub struct RemovedNoticeBuffer {
    headers: VecDeque<NoticeHeader>,
    values: RawVecDeque,
    end: NoticeSequence,
}

// SAFETY: construction and append require Send + Sync erased values. Shared
// access returns only read pointers; mutation requires an exclusive borrow.
unsafe impl Send for RemovedNoticeBuffer {}
unsafe impl Sync for RemovedNoticeBuffer {}

impl RemovedNoticeBuffer {
    /// 创建从指定序号开始的空缓冲。
    ///
    /// # Safety
    /// 布局对应可字节搬移的 Send + Sync 类型；调用者负责移出并释放所有旧值。
    pub unsafe fn new(layout: Layout, start: NoticeSequence) -> Self {
        Self {
            headers: VecDeque::new(),
            values: unsafe { RawVecDeque::new(layout) },
            end: start,
        }
    }

    pub fn end(&self) -> NoticeSequence {
        self.end
    }

    pub fn first(&self) -> NoticeSequence {
        NoticeSequence(self.end.0 - self.len() as u64)
    }

    pub fn len(&self) -> usize {
        self.headers.len()
    }

    pub fn is_empty(&self) -> bool {
        self.headers.is_empty()
    }

    /// 头和值都安装后才推进尾界。
    ///
    /// # Safety
    /// value 必须是构造时约定的 Send + Sync 类型，且在移入期间有效、与缓冲不别名。
    pub unsafe fn append(
        &mut self,
        entity: Entity,
        tick: ChangeTick,
        value: OwningPtr<'_>,
    ) -> NoticeSequence {
        let sequence = self.end;
        let next = sequence.0.checked_add(1).expect("通知序号耗尽");
        // 所有可能失败的扩容都在接管旧值前完成。
        self.headers.reserve(1);
        unsafe { self.values.push_back(value) };
        self.headers.push_back(NoticeHeader {
            entity,
            tick,
            sequence,
        });
        self.end = NoticeSequence(next);
        sequence
    }

    pub fn get(&self, sequence: NoticeSequence) -> Option<(NoticeHeader, Ptr<'_>)> {
        let index = usize::try_from(sequence.0.checked_sub(self.first().0)?).ok()?;
        let header = *self.headers.get(index)?;
        Some((header, self.values.get(index).expect("Removed 旧值缺失")))
    }

    /// 成对移出队首；不搬移或释放分配。返回的值责任由调用者接管。
    pub fn pop_before(&mut self, end: NoticeSequence) -> Option<OwningPtr<'_>> {
        if self.first().0 >= end.0 || self.is_empty() {
            return None;
        }
        let value = self.values.pop_front().expect("Removed 旧值缺失");
        self.headers.pop_front();
        Some(value)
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
