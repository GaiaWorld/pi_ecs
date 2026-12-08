//! 点查接口复用查询绑定的实现。
use super::*;

impl<Q: QueryData, F: QueryFilter> Lookup<'_, Q, F> {
    pub(super) fn get_mut_inner(&mut self, entity: Entity) -> Result<Q::Item<'_, '_>, EcsError> {
        self.binding.get_mut(entity)
    }
}

impl<Q: QueryData, F: QueryFilter> Lookup<'_, Q, F> {
    pub(super) fn get_inner(&self, entity: Entity) -> Result<ReadOnlyItem<'_, '_, Q>, EcsError> {
        self.binding.get(entity)
    }
}

impl<Q: QueryData, F: QueryFilter> Lookup<'_, Q, F> {
    pub(super) fn get_many_inner<const N: usize>(
        &self,
        entities: [Entity; N],
    ) -> Result<[ReadOnlyItem<'_, '_, Q>; N], crate::query::BatchQueryError> {
        self.binding.get_many(entities)
    }
}

impl<Q: QueryData, F: QueryFilter> Lookup<'_, Q, F> {
    pub(super) fn get_many_mut_inner<const N: usize>(
        &mut self,
        entities: [Entity; N],
    ) -> Result<[Q::Item<'_, '_>; N], crate::query::BatchQueryError> {
        self.binding.get_many_mut(entities)
    }
}
