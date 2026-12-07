//! 固定批量验证及流式点查。
use super::*;
use crate::query::QueryState;
use pi_ecs_types::entity::Entity;

unsafe fn prepare_batch<
    'a,
    Q: QueryData,
    F: QueryFilter,
    D: QueryData<State = Q::State, FetchState = Q::FetchState>,
    const N: usize,
>(
    state: &QueryState<Q, F>,
    access: &crate::query_fetch::FetchAccess<'a>,
    entities: [Entity; N],
) -> Result<[D::Item<'a, 'a>; N], BatchQueryError> {
    use crate::query_fetch::QueryFetch;
    let mut plans = Vec::with_capacity(N);
    for (index, entity) in entities.into_iter().enumerate() {
        let plan =
            unsafe { QueryState::<Q, F>::prepare_projected_target::<D>(state, access, entity) }
                .map_err(|error| {
                    let cause =
                        error
                            .downcast_ref::<QueryEntityContext>()
                            .map(|cause| match cause {
                                QueryEntityContext::NoSuchEntity(entity) => {
                                    QueryEntityContext::NoSuchEntity(*entity)
                                }
                                QueryEntityContext::NotMatched(entity) => {
                                    QueryEntityContext::NotMatched(*entity)
                                }
                                QueryEntityContext::AliasedEntity(entity) => {
                                    QueryEntityContext::AliasedEntity(*entity)
                                }
                            });
                    if let Some(cause) = cause {
                        error.attach(BatchQueryContext { index, cause })
                    } else {
                        error
                    }
                })?;
        plans.push(plan);
    }
    let mut plans = plans.into_iter();
    Ok(std::array::from_fn(|_| {
        let (target, mut fetch) = plans.next().expect("批量准备结果数量一致");
        // SAFETY: each target passed validation; the caller proves read-only or distinct writes.
        unsafe { fetch.fetch_at(&target) }
    }))
}
impl<Q: QueryData, F: QueryFilter> QueryBinding<'_, Q, F> {
    pub(crate) fn get_many<const N: usize>(
        &self,
        entities: [Entity; N],
    ) -> Result<[ReadOnlyItem<'_, '_, Q>; N], BatchQueryError> {
        let access = self.read_access()?;
        // SAFETY: read-only data permits duplicate entity results.
        unsafe { prepare_batch::<Q, F, Q::ReadOnly, N>(self.state, &access, entities) }
    }
}
impl<Q: QueryData, F: QueryFilter> QueryBinding<'_, Q, F> {
    pub(crate) fn get_many_mut<'a, const N: usize>(
        &'a mut self,
        _entities: [Entity; N],
    ) -> Result<[Q::Item<'a, 'a>; N], BatchQueryError> {
        {
            let mut seen = std::collections::HashSet::new();
            for (index, entity) in _entities.into_iter().enumerate() {
                if !seen.insert(entity) {
                    return Err(pi_ecs_types::error::classified_error(
                        pi_ecs_types::error::ErrorKind::Conflict,
                        "可变批次包含重复实体",
                    )
                    .attach(BatchQueryContext {
                        index,
                        cause: QueryEntityContext::AliasedEntity(entity),
                    }));
                }
            }
            let access = self.write_access()?;
            // SAFETY: the exclusive short borrow protects this batch and full identities are unique.
            unsafe { prepare_batch::<Q, F, Q, N>(self.state, &access, _entities) }
        }
    }
}
impl<'a, Q: QueryData, F: QueryFilter, I: Iterator<Item = Entity>> QueryMany<'a, '_, Q, F, I> {
    pub(crate) fn next_inner(
        _iter: &mut QueryMany<'a, '_, Q, F, I>,
    ) -> Option<Result<ReadOnlyItem<'a, 'a, Q>, QueryEntityError>> {
        let entity = _iter.entities.next()?;
        Some(_iter.query.get(entity))
    }
}
impl<Q: QueryData, F: QueryFilter, I: Iterator<Item = Entity>> QueryManyMut<'_, '_, Q, F, I> {
    pub(crate) fn fetch_next_inner<'a>(
        _iter: &'a mut QueryManyMut<'_, '_, Q, F, I>,
    ) -> Option<Result<Q::Item<'a, 'a>, QueryEntityError>> {
        let entity = _iter.entities.next()?;
        Some(_iter.query.get_mut(entity))
    }
}
