//! 构造独占维护所用的填洞计划并查询行号重定位。
use super::{RowCompactionPlan, RowMove, TableRow};

impl RowCompactionPlan {
    pub(super) fn build_inner(
        rows: &crate::entity_columns::EntityColumns,
    ) -> Result<Self, std::collections::TryReserveError> {
        let old_len = rows.members.len();
        // Each published null is recorded exactly once, whether it was published
        // as a hole or retired later. Exclusive maintenance freezes both views.
        let holes = rows.pending_removals.lock().expect("退休队列已损坏");
        let len = old_len - holes.len();
        let mut plan = Self {
            moves: Vec::new(),
            len,
            old_len,
        };
        if holes.is_empty()
            || len == 0
            || matches!(holes.as_slice(), [hole] if *hole as usize == len)
        {
            return Ok(plan);
        }
        plan.moves.try_reserve_exact(holes.len().min(len))?;
        let mut source = old_len;
        let mut fill = |target: usize| {
            source -= 1;
            while rows.entity(source).is_none() {
                source -= 1;
            }
            debug_assert!(source >= len && target < len);
            plan.moves.push(RowMove {
                source: TableRow::new(source as u32),
                target: TableRow::new(target as u32),
            });
        };
        match holes.as_slice() {
            [hole] => {
                if (*hole as usize) < len {
                    fill(*hole as usize);
                }
            }
            holes if (holes.len() as f64) * (holes.len() as f64).log2() < len as f64 => {
                let mut targets = Vec::new();
                targets.try_reserve_exact(holes.len())?;
                targets.extend(holes.iter().copied().filter(|&row| (row as usize) < len));
                targets.sort_unstable();
                for target in targets {
                    fill(target as usize);
                }
            }
            _ => {
                for target in 0..len {
                    if rows.entity(target).is_none() {
                        fill(target);
                    }
                }
            }
        }
        Ok(plan)
    }

    /// Moves are recorded in descending source order, without an identity map.
    pub(super) fn relocated_inner(&self, row: TableRow) -> TableRow {
        if (row.index() as usize) < self.len {
            return row;
        }
        self.moves
            .binary_search_by(|step| row.index().cmp(&step.source.index()))
            .map_or(row, |index| self.moves[index].target)
    }
}
