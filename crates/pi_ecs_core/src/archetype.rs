#[path = "archetype_inner.rs"]
mod archetype_inner;
pub use pi_ecs_storage::archetype::{Archetype, ArchetypeLayout, ComponentStorage};
use pi_ecs_storage::storage::WorldStorage;
use pi_ecs_types::entity::ArchetypeId;

/// Snapshot of the published variant prefix of every Table.
#[derive(Clone)]
pub struct ArchetypeIter<'a> {
    storage: &'a WorldStorage,
    ends: std::sync::Arc<[usize]>,
    table: usize,
    variant: usize,
    remaining: usize,
}

impl<'a> ArchetypeIter<'a> {
    /// # 用途
    /// 记录每张 Table 当前已发布的原型前缀。
    pub(crate) fn new(storage: &'a WorldStorage) -> Self {
        Self::new_inner(storage)
    }

    /// # 用途
    /// 按相对当前游标的偏移读取原型，不推进遍历。
    pub fn get(&self, offset: usize) -> Option<&'a Archetype> {
        self.get_inner(offset)
    }

    /// # 用途
    /// 在本次快照范围内按完整编号查找原型。
    pub(crate) fn find(&self, id: ArchetypeId) -> Option<&'a Archetype> {
        self.find_inner(id)
    }

    /// # 用途
    /// 从当前游标复制一个独立的遍历器。
    pub fn iter(&self) -> Self {
        self.iter_inner()
    }
}

impl<'a> Iterator for ArchetypeIter<'a> {
    type Item = &'a Archetype;

    /// # 用途
    /// 返回下一个快照内原型并推进游标。
    fn next(&mut self) -> Option<Self::Item> {
        self.next_inner()
    }

    /// # 用途
    /// 返回准确的剩余项数。
    fn size_hint(&self) -> (usize, Option<usize>) {
        (self.remaining, Some(self.remaining))
    }
}
impl ExactSizeIterator for ArchetypeIter<'_> {}
