use crate::{column::Column, compact::RowCompactionPlan};
use pi_append_vec::AppendVec;
use pi_ecs_types::entity::{Entity, Key, KeyData};
use pi_null::Null;
use std::sync::atomic::{AtomicU64, Ordering};
use std::{cell::UnsafeCell, sync::Arc};

/// Shared physical row layout. A null entity is a retired row.
pub(crate) struct EntityColumns {
    pub(crate) members: AppendVec<AtomicU64>,
    // One stable allocation for all descriptors; the directory is never replaced.
    pub(crate) columns: Arc<[UnsafeCell<Column>]>,
    pub(crate) pending_rows: std::sync::Mutex<std::collections::VecDeque<Option<Entity>>>,
    pub(crate) pending_removals: std::sync::Mutex<Vec<u32>>,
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

// SAFETY: shared directory access grants no structural writes. Cold maintenance
// requires the owning row set to be exclusively borrowed; running views obey
// the per-column access contract. Arc is only used as a stable allocation.
unsafe impl Send for EntityColumns {}

// SAFETY: see the directory access contract above.
unsafe impl Sync for EntityColumns {}

impl EntityColumns {
    pub(crate) fn push_member(&self, entity: Entity) -> usize {
        let row = self.members.push(AtomicU64::new(entity.data().as_ffi()));
        if entity.is_null() {
            self.pending_removals
                .lock()
                .expect("退休队列已损坏")
                .push(row as u32);
        }
        row
    }

    pub(crate) fn decode_member(slot: &AtomicU64) -> Option<Entity> {
        let entity = Entity::from(KeyData::from_ffi(slot.load(Ordering::Acquire)));
        (!entity.is_null()).then_some(entity)
    }

    pub(crate) fn new(columns: Box<[Column]>) -> Self {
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

    /// Reserve the next row only after all slot preparations succeed.
    pub(crate) fn claim_row(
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

    /// Complete any claimed row, publishing only the contiguous ready prefix.
    pub(crate) fn complete_row(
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
            self.push_member(entity);
            pending.pop_front();
        }
        Ok(())
    }

    pub(crate) fn has_removals(&self) -> bool {
        !self
            .pending_removals
            .lock()
            .expect("退休队列已损坏")
            .is_empty()
    }

    pub(crate) fn entity(&self, row: usize) -> Option<Entity> {
        self.members.get(row).and_then(Self::decode_member)
    }

    pub(crate) fn retire(&self, row: u32) {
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

    pub(crate) fn compact_rows(&mut self, plan: &RowCompactionPlan) {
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
