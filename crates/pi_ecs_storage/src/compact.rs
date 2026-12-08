//! 参考 pi_world 的批量填洞计划；不同列与实体行应用同一动作表。
use crate::table::TableRow;
#[path = "compact_inner.rs"]
mod compact_inner;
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
    /// # 用途
    /// 在独占维护期依据已发布行和退休队列计算填洞步骤；分配失败不修改存储。
    pub(crate) fn build(
        rows: &crate::entity_columns::EntityColumns,
    ) -> Result<Self, std::collections::TryReserveError> {
        Self::build_inner(rows)
    }

    /// # 用途
    /// 查询原行整理后的行号；没有对应搬移动作时返回原行号。
    pub(crate) fn relocated(&self, row: TableRow) -> TableRow {
        self.relocated_inner(row)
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
