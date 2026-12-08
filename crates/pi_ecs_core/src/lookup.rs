//! 点查参数，不申请成员扫描权限；读写投影与 Query 一致。
#[path = "lookup_inner.rs"]
mod lookup_inner;

use crate::query::{NoFilter, QueryBinding, QueryData, QueryFilter, ReadOnlyItem};
use pi_ecs_types::{entity::Entity, error::EcsError};

/// 按完整实体键点查已发布实体，原始 Q 决定系统授权。
pub struct Lookup<'w, Q: QueryData, F: QueryFilter = NoFilter> {
    /// 共用查询绑定；只暴露点查，结果不能超过本次借用。
    pub(crate) binding: QueryBinding<'w, Q, F>,
}

impl<Q: QueryData, F: QueryFilter> Lookup<'_, Q, F> {
    /// # 用途
    /// 按 entity 点查原描述的结果，独占短借期间不能再次借用该 Lookup。
    /// 实体未发布或过滤不符时返回分类错误。
    pub fn get_mut(&mut self, entity: Entity) -> Result<Q::Item<'_, '_>, EcsError> {
        self.get_mut_inner(entity)
    }
}

impl<Q: QueryData, F: QueryFilter> Lookup<'_, Q, F> {
    /// # 用途
    /// 按 entity 取得只读投影，不写值或标记变化；缺失或不匹配时返回分类错误。
    pub fn get(&self, entity: Entity) -> Result<ReadOnlyItem<'_, '_, Q>, EcsError> {
        self.get_inner(entity)
    }
}

impl<'w, Q: QueryData, F: QueryFilter> Lookup<'w, Q, F> {
    /// Looks up every key in input order; duplicates are allowed and an error returns no partial results.
    pub fn get_many<const N: usize>(
        &self,
        entities: [Entity; N],
    ) -> Result<[ReadOnlyItem<'_, '_, Q>; N], crate::query::BatchQueryError> {
        self.get_many_inner(entities)
    }

    /// Looks up keys in input order, returning a result for each key.
    pub fn iter_many<I: IntoIterator<Item = Entity>>(
        &self,
        entities: I,
    ) -> crate::query::QueryMany<'_, 'w, Q, F, I::IntoIter> {
        crate::query::QueryMany {
            query: &self.binding,
            entities: entities.into_iter(),
        }
    }
}

impl<'w, Q: QueryData, F: QueryFilter> Lookup<'w, Q, F> {
    /// Looks up every key in input order; duplicate keys are rejected before fetching values.
    pub fn get_many_mut<const N: usize>(
        &mut self,
        entities: [Entity; N],
    ) -> Result<[Q::Item<'_, '_>; N], crate::query::BatchQueryError> {
        self.get_many_mut_inner(entities)
    }

    /// Looks up keys in input order with a short borrow per result; duplicates are allowed.
    pub fn iter_many_mut<I: IntoIterator<Item = Entity>>(
        &mut self,
        entities: I,
    ) -> crate::query::QueryManyMut<'_, 'w, Q, F, I::IntoIter> {
        crate::query::QueryManyMut {
            query: &mut self.binding,
            entities: entities.into_iter(),
        }
    }
}
