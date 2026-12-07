//! 参考 pi_world 的批量填洞计划；不同列与实体行应用同一动作表。
use crate::table::TableRow;
/// 把一个尾部存活行移到前方退休洞；源、目标不重叠且不得重复使用。
pub(crate) struct RowMove {
    /// 拥有全列活值的源行，完成后无值。
    pub(crate) source: TableRow,
    /// 无业务值的退休洞，完成后拥有整行。
    pub(crate) target: TableRow,
}
/// 独占压实时构造并消费的行计划，不改变组件逻辑变化状态。
pub(crate) struct RowCompactionPlan {
    /// 对全部组件列、行标记和位置修复共用的确定动作。
    pub(crate) moves: Vec<RowMove>,
    /// 填洞后存活前缀长度，截去区域不得仍有业务值。
    pub(crate) len: usize,
    /// 整理前的已发布行范围上界。
    pub(crate) old_len: usize,
}

impl RowCompactionPlan {
    pub(crate) fn build(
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
    pub(crate) fn relocated(&self, row: TableRow) -> TableRow {
        if (row.index() as usize) < self.len {
            return row;
        }
        self.moves
            .binary_search_by(|step| row.index().cmp(&step.source.index()))
            .map_or(row, |index| self.moves[index].target)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity_columns::EntityColumns;
    use pi_ecs_types::entity::{Entity, KeyData};

    #[test]
    fn hole_plans_match_tail_fill_for_sparse_and_dense_shapes() {
        let check = |size: usize, holes: &[usize]| {
            let rows = EntityColumns::new(Box::new([]));
            for row in 0..size {
                rows.push_member(Entity::from(KeyData::new(row as u32, 1)));
            }
            for &hole in holes.iter().rev() {
                rows.retire(hole as u32);
                rows.retire(hole as u32);
            }
            let mut reference: Vec<_> = (0..size)
                .map(|row| (!holes.contains(&row)).then_some(row))
                .collect();
            let mut expected = Vec::new();
            let mut target = 0;
            while target < reference.len() {
                if reference[target].is_none() {
                    let source = reference.len() - 1;
                    let last = reference.pop().unwrap();
                    if target < reference.len() {
                        reference[target] = last;
                        if last.is_some() {
                            expected.push((source as u32, target as u32));
                        }
                    }
                } else {
                    target += 1;
                }
            }
            let plan = RowCompactionPlan::build(&rows).unwrap();
            assert_eq!(plan.len, reference.len());
            assert_eq!(
                plan.moves
                    .iter()
                    .map(|m| (m.source.index(), m.target.index()))
                    .collect::<Vec<_>>(),
                expected
            );
            for (source, target) in expected {
                assert_eq!(plan.relocated(TableRow::new(source)), TableRow::new(target));
            }
        };
        for mask in 0..256 {
            let holes: Vec<_> = (0..8).filter(|row| mask & (1 << row) != 0).collect();
            check(8, &holes);
        }
        check(4096, &[2]);
        check(4096, &[3, 97, 4093, 4095]);
    }
}
// 少量洞可排序洞位置，大量洞可扫描行；参照 pi_world::Table::removes_action。
// 两种算法必须遵守相同的源尾行→前洞规则，不能由 HashMap 迭代顺序决定结果。
