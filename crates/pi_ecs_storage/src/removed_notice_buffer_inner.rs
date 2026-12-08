use super::{
    ChangeTick, Entity, Layout, NoticeHeader, NoticeSequence, OwningPtr, Ptr, RawVecDeque,
    RemovedNoticeBuffer, VecDeque,
};

impl RemovedNoticeBuffer {
    pub(super) unsafe fn new_inner(layout: Layout, start: NoticeSequence) -> Self {
        Self {
            headers: VecDeque::new(),
            values: unsafe { RawVecDeque::new(layout) },
            end: start,
        }
    }
    pub(super) fn first_inner(&self) -> NoticeSequence {
        NoticeSequence(self.end.0 - self.len() as u64)
    }
    pub(super) unsafe fn append_inner(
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
    pub(super) fn get_inner(&self, sequence: NoticeSequence) -> Option<(NoticeHeader, Ptr<'_>)> {
        let index = usize::try_from(sequence.0.checked_sub(self.first_inner().0)?).ok()?;
        let header = *self.headers.get(index)?;
        Some((header, self.values.get(index).expect("Removed 旧值缺失")))
    }
    pub(super) fn pop_before_inner(&mut self, end: NoticeSequence) -> Option<OwningPtr<'_>> {
        if self.first_inner().0 >= end.0 || self.is_empty() {
            return None;
        }
        let value = self.values.pop_front().expect("Removed 旧值缺失");
        self.headers.pop_front();
        Some(value)
    }
}
