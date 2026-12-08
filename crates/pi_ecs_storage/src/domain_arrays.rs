//! 按出生分区索引的连续目录，头两个分区内联保存。
#[path = "domain_arrays_inner.rs"]
mod domain_arrays_inner;
use pi_ecs_types::error::EcsError;

/// # 用途
/// 保存非空、始终连续的分区前缀。
pub(crate) struct DomainArrays<A> {
    /// # 用途
    /// 必定存在的分区 0。
    first: A,
    /// # 用途
    /// 分区 1；存在溢出槽时必定存在。
    second: Option<A>,
    /// # 用途
    /// 依序保存从分区 2 开始的其余槽。
    overflow: Box<[A]>,
}

impl<A> DomainArrays<A> {
    /// # 用途
    /// 返回当前已创建的分区数。
    pub(crate) fn len(&self) -> usize {
        self.len_inner()
    }

    /// # 用途
    /// 用 create 按分区顺序创建 domains 个槽；domains 为 0 时 panic。
    pub(crate) fn with_domains(domains: usize, create: impl FnMut() -> A) -> Self {
        Self::with_domains_inner(domains, create)
    }

    /// # 用途
    /// 共享借用 index 指定的分区；不存在则返回 None。
    #[inline]
    pub(crate) fn domain(&self, index: usize) -> Option<&A> {
        self.domain_inner(index)
    }

    /// # 用途
    /// 独占借用 index 指定的分区；不存在则返回 None。
    pub(crate) fn domain_mut(&mut self, index: usize) -> Option<&mut A> {
        self.domain_mut_inner(index)
    }

    /// # 用途
    /// 按分区号升序借用现有槽。
    pub(crate) fn iter(&self) -> impl Iterator<Item = &A> + '_ {
        self.iter_inner()
    }

    /// # 用途
    /// 按需用 create 补齐到 index 并返回其独占借用；已有槽保留原值。
    /// 预留容量失败返回错误，且不改变目录。
    pub(crate) fn ensure_domain(
        &mut self,
        index: usize,
        create: impl FnMut() -> A,
    ) -> Result<&mut A, EcsError> {
        self.ensure_domain_inner(index, create)
    }
}
