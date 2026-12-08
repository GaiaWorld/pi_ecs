//! 实体行的发布、退休与独占整理。
use super::{AppendVec, AtomicU64, Column, Entity, EntityColumns, RowCompactionPlan, UnsafeCell};
use pi_ecs_types::entity::{Key, KeyData};
use pi_null::Null;
use std::sync::atomic::Ordering;

impl EntityColumns {
    pub(super) fn push_member_inner(&self, entity: Entity) -> usize {
        let row = self.members.push(AtomicU64::new(entity.data().as_ffi()));
        if entity.is_null() {
            self.pending_removals
                .lock()
                .expect("退休队列已损坏")
                .push(row as u32);
        }
        row
    }

    pub(super) fn decode_member_inner(slot: &AtomicU64) -> Option<Entity> {
        let entity = Entity::from(KeyData::from_ffi(slot.load(Ordering::Acquire)));
        (!entity.is_null()).then_some(entity)
    }

    pub(super) fn new_inner(columns: Box<[Column]>) -> Self {
        Self {
            members: AppendVec::default(),
            columns: columns
                .into_vec()
                .into_iter()
                .map(UnsafeCell::new)
                .collect(),
            pending_rows: Default::default(),
            pending_removals: Default::default(),
        }
    }

    pub(super) fn claim_row_inner(
        &self,
        limit: usize,
        prepare: impl FnOnce(usize) -> Result<(), pi_ecs_types::error::EcsError>,
    ) -> Result<usize, pi_ecs_types::error::EcsError> {
        use pi_ecs_types::error::{classified_error, ErrorKind};
        let mut pending = self.pending_rows.lock().expect("行队列已损坏");
        let row = self.members.len() + pending.len();
        if row >= limit {
            return Err(classified_error(ErrorKind::ResourceExhausted, "行容量耗尽"));
        }
        prepare(row)?;
        pending.push_back(None);
        Ok(row)
    }

    pub(super) fn complete_row_inner(
        &self,
        row: usize,
        entity: Entity,
    ) -> Result<(), pi_ecs_types::error::EcsError> {
        use pi_ecs_types::error::{classified_error, ErrorKind};
        let mut pending = self.pending_rows.lock().expect("行队列已损坏");
        let Some(entry) = row
            .checked_sub(self.members.len())
            .and_then(|offset| pending.get_mut(offset))
            .filter(|entry| entry.is_none())
        else {
            return Err(classified_error(
                ErrorKind::InvalidInput,
                "行未认领或已完成",
            ));
        };
        *entry = Some(entity);
        while let Some(Some(entity)) = pending.front().copied() {
            self.push_member_inner(entity);
            pending.pop_front();
        }
        Ok(())
    }

    pub(super) fn has_removals_inner(&self) -> bool {
        !self
            .pending_removals
            .lock()
            .expect("退休队列已损坏")
            .is_empty()
    }

    pub(super) fn entity_inner(&self, row: usize) -> Option<Entity> {
        self.members.get(row).and_then(Self::decode_member_inner)
    }

    pub(super) fn retire_inner(&self, row: u32) {
        if let Some(slot) = self.members.get(row as usize) {
            let null = Entity::null().data().as_ffi();
            if slot.swap(null, Ordering::AcqRel) != null {
                self.pending_removals
                    .lock()
                    .expect("退休队列已损坏")
                    .push(row);
            }
        }
    }

    pub(super) fn compact_rows_inner(&mut self, plan: &RowCompactionPlan) {
        if plan.len == plan.old_len {
            return;
        }
        for slot in self.columns.iter() {
            // SAFETY: exclusive maintenance; all columns use the same row plan.
            unsafe { (&mut *slot.get()).compact_rows(plan) };
        }
        for action in &plan.moves {
            let null = Entity::null().data().as_ffi();
            let entity =
                std::mem::replace(self.members[action.source.index() as usize].get_mut(), null);
            *self.members[action.target.index() as usize].get_mut() = entity;
        }
        self.members.retain_range_and_compact(0..plan.len, 0);
        self.pending_removals
            .get_mut()
            .expect("退休队列已损坏")
            .clear();
    }
}

#[cfg(all(test, not(target_family = "wasm")))]
#[test]
fn retiring_one_member_does_not_disturb_concurrent_append() {
    let rows = EntityColumns::new(Box::new([]));
    let first = Entity::from(KeyData::new(1, 1));
    let second = Entity::from(KeyData::new(2, 1));
    let next = Entity::from(KeyData::new(3, 1));
    assert_eq!(rows.push_member(first), 0);
    assert_eq!(rows.push_member(second), 1);
    let claim = rows.claim_row(8, |_| Ok(())).unwrap();
    std::thread::scope(|scope| {
        scope.spawn(|| rows.retire(0));
        scope.spawn(|| rows.complete_row(claim, next).unwrap());
        assert_eq!(rows.entity(1), Some(second));
    });
    rows.retire(0);
    assert_eq!(rows.members.len(), 3);
    assert_eq!(rows.entity(0), None);
    assert_eq!(rows.entity(claim), Some(next));
    assert_eq!(&*rows.pending_removals.lock().unwrap(), &[0]);
}
