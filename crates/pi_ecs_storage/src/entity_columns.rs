#[path = "entity_columns_inner.rs"]
mod entity_columns_inner;

use crate::{column::Column, compact::RowCompactionPlan};
use pi_append_vec::AppendVec;
use pi_ecs_types::entity::Entity;
use std::sync::atomic::AtomicU64;
use std::{cell::UnsafeCell, sync::Arc};

/// # 用途
/// 共享物理行集；空实体表示已退休行。
pub(crate) struct EntityColumns {
    /// # 用途
    /// 已发布成员槽；退休行在整理前仍占行号。
    pub(crate) members: AppendVec<AtomicU64>,
    /// # 用途
    /// 固定分配中的列描述符目录。
    pub(crate) columns: Arc<[UnsafeCell<Column>]>,
    /// # 用途
    /// 按认领顺序记录未发布行；None 表示尚未完成。
    pub(crate) pending_rows: std::sync::Mutex<std::collections::VecDeque<Option<Entity>>>,
    /// # 用途
    /// 等待独占维护整理的退休行号。
    pub(crate) pending_removals: std::sync::Mutex<Vec<u32>>,
}

// SAFETY: shared directory access grants no structural writes. Cold maintenance
// requires the owning row set to be exclusively borrowed; running views obey
// the per-column access contract. Arc is only used as a stable allocation.
unsafe impl Send for EntityColumns {}

// SAFETY: see the directory access contract above.
unsafe impl Sync for EntityColumns {}

impl EntityColumns {
    /// # 用途
    /// 追加已发布成员；空实体也占用行号并入退休队列。
    pub(crate) fn push_member(&self, entity: Entity) -> usize {
        self.push_member_inner(entity)
    }

    /// # 用途
    /// 以 Acquire 读取成员槽，空实体返回 None。
    pub(crate) fn decode_member(slot: &AtomicU64) -> Option<Entity> {
        Self::decode_member_inner(slot)
    }

    /// # 用途
    /// 用给定列建立空行集，将列目录存入固定分配体。
    pub(crate) fn new(columns: Box<[Column]>) -> Self {
        Self::new_inner(columns)
    }

    /// # 用途
    /// 所有槽准备成功后认领下一行；准备失败不推进队列。
    pub(crate) fn claim_row(
        &self,
        limit: usize,
        prepare: impl FnOnce(usize) -> Result<(), pi_ecs_types::error::EcsError>,
    ) -> Result<usize, pi_ecs_types::error::EcsError> {
        self.claim_row_inner(limit, prepare)
    }

    /// # 用途
    /// 完成已认领行，仅发布队首连续完成的行。
    pub(crate) fn complete_row(
        &self,
        row: usize,
        entity: Entity,
    ) -> Result<(), pi_ecs_types::error::EcsError> {
        self.complete_row_inner(row, entity)
    }

    /// # 用途
    /// 判断是否有待整理的退休行。
    pub(crate) fn has_removals(&self) -> bool {
        self.has_removals_inner()
    }

    /// # 用途
    /// 读取已发布成员；越界或退休返回 None。
    pub(crate) fn entity(&self, row: usize) -> Option<Entity> {
        self.entity_inner(row)
    }

    /// # 用途
    /// 将已发布成员置空并登记退休；重复退休不重复登记。
    pub(crate) fn retire(&self, row: u32) {
        self.retire_inner(row)
    }

    /// # 用途
    /// 独占维护时用同一计划整理所有列和成员，再清空退休队列。
    pub(crate) fn compact_rows(&mut self, plan: &RowCompactionPlan) {
        self.compact_rows_inner(plan)
    }
}
