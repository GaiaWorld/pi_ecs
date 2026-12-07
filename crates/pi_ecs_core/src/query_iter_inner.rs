//! 查询迭代：每个缓存范围只绑定一次 fetch，逐行验证发布位置。
use crate::{
    query::{Query, QueryData, QueryFilter},
    query_iter::QueryIter,
};
use pi_ecs_types::error::EcsError;
impl<Q: QueryData, F: QueryFilter> Query<'_, Q, F> {
    pub(crate) fn iter_inner<'a>(
        query: &'a Self,
    ) -> Result<QueryIter<'a, Q, F, Q::ReadOnly>, EcsError> {
        let access = query.binding.read_access()?;
        Ok(QueryIter::new_bound(query.binding.state, access))
    }
}
impl<Q: QueryData, F: QueryFilter> Query<'_, Q, F> {
    pub(crate) fn iter_mut_inner<'a>(query: &'a mut Self) -> Result<QueryIter<'a, Q, F>, EcsError> {
        let access = query.binding.write_access()?;
        Ok(QueryIter::new_bound(query.binding.state, access))
    }
}
impl<'w, Q: QueryData, F: QueryFilter, D: QueryData<State = Q::State, FetchState = Q::FetchState>>
    QueryIter<'w, Q, F, D>
{
    fn new_bound(
        state: &'w crate::query::QueryState<Q, F>,
        access: crate::query_fetch::FetchAccess<'w>,
    ) -> Self {
        Self {
            access,
            state,
            table_cursor: 0,
            variant_cursor: 0,
            member_cursor: 0,
            current: None,
            table_members: None,
        }
    }

    pub(crate) fn next_inner(iter: &mut Self) -> Option<D::Item<'w, 'w>> {
        {
            use crate::{
                query::QueryTable,
                query_fetch::{FetchEntity, FetchScope, FilterFetch, PreparedFetch, QueryFetch},
            };
            use pi_ecs_types::entity::ArchetypeId;
            let world = iter.access.world.pointer.as_ptr();
            // SAFETY: the bound query keeps the access state alive.
            assert!(
                unsafe { &(*world).access }.mode.get() != crate::world::AccessMode::Stopped,
                "World 已停止"
            );
            // SAFETY: only read identity/member metadata under the original authorization.
            let (storage, entities) = unsafe {
                (
                    (&*std::ptr::addr_of!((*world).storage))
                        .as_ref()
                        .expect("查询存储缺失"),
                    &*std::ptr::addr_of!((*world).entities),
                )
            };
            loop {
                let entry = iter.state.cache.tables.get(iter.table_cursor)?;
                let table = pi_ecs_types::entity::TableId(
                    u16::try_from(usize::from(iter.state.cache.first_table) + iter.table_cursor)
                        .expect("查询 Table 编号越界"),
                );
                let (scope, plan, len) = match entry {
                    QueryTable::Uniform { fetch } => (
                        FetchScope::Table { table },
                        fetch,
                        storage.published_rows(table).expect("查询 Table 缺失"),
                    ),
                    QueryTable::Variants { entries, .. } if iter.variant_cursor < entries.len() => {
                        let (variant, fetch) = &entries[iter.variant_cursor];
                        let archetype = ArchetypeId {
                            table,
                            variant: *variant,
                        };
                        (
                            FetchScope::Archetype { archetype },
                            fetch,
                            storage.member_len(archetype).expect("查询原型缺失"),
                        )
                    }
                    _ => {
                        iter.table_cursor += 1;
                        iter.variant_cursor = 0;
                        iter.member_cursor = 0;
                        iter.current = None;
                        iter.table_members = None;
                        continue;
                    }
                };
                if iter.member_cursor >= len as usize {
                    if matches!(scope, FetchScope::Table { .. }) {
                        iter.table_cursor += 1;
                    } else {
                        iter.variant_cursor += 1;
                    }
                    iter.member_cursor = 0;
                    iter.current = None;
                    iter.table_members = None;
                    continue;
                }
                if iter.current.is_none() {
                    if let FetchScope::Table { table } = scope {
                        let table = storage.table(table).expect("查询 Table 缺失");
                        iter.table_members = Some(Box::new(table.entities_from(0)));
                    }
                    iter.access.table_scan_end = match scope {
                        FetchScope::Table { .. } => Some(len as usize),
                        FetchScope::Archetype { .. } => None,
                    };
                    // SAFETY: these typed plans and the leaf authorization came from the same frozen cache.
                    iter.current = Some(unsafe {
                        PreparedFetch {
                            data: D::Fetch::prepare(
                                &iter.access,
                                scope,
                                &iter.state.data_state,
                                &plan.data,
                            )
                            .expect("查询数据绑定失效"),
                            filter: F::prepare(
                                &iter.access,
                                scope,
                                &iter.state.filter_state,
                                &plan.filter,
                            )
                            .expect("查询过滤绑定失效"),
                        }
                    });
                }
                let row = iter.member_cursor as u32;
                iter.member_cursor += 1;
                let (entity, table_row) = match scope {
                    FetchScope::Table { .. } => {
                        let Some(entity) = iter
                            .table_members
                            .as_mut()
                            .unwrap()
                            .next()
                            .expect("Table 扫描提前结束")
                        else {
                            continue;
                        };
                        (entity, row)
                    }
                    FetchScope::Archetype { archetype } => {
                        let Some(member) = storage.member(archetype, row) else {
                            continue;
                        };
                        (member.entity, member.table_row.index())
                    }
                };
                let fetch = iter.current.as_mut().unwrap();
                let target = FetchEntity::scan(entity, entities, scope, table_row, row);
                // SAFETY: each live row belongs to exactly one plan range and is visited once;
                // filter reads complete before the data fetch can create a mutable result.
                if unsafe { fetch.filter.matches(&target) } {
                    return Some(unsafe { fetch.data.fetch_at(&target) });
                }
            }
        }
    }
}
