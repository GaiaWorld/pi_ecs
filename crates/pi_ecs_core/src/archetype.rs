#[path = "archetype_inner.rs"]
#[cfg(test)]
mod archetype_inner;
pub use pi_ecs_storage::archetype::{Archetype, ArchetypeLayout, ComponentStorage};
use pi_ecs_storage::storage::WorldStorage;
use pi_ecs_types::entity::{ArchetypeId, TableId, VariantId};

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
    pub(crate) fn new(storage: &'a WorldStorage) -> Self {
        let ends: std::sync::Arc<[_]> = (0..storage.table_count())
            .map(|table| storage.variant_count(TableId(table as u16)))
            .collect();
        let remaining = ends.iter().sum();
        Self {
            storage,
            ends,
            table: 0,
            variant: 0,
            remaining,
        }
    }

    pub fn get(&self, mut offset: usize) -> Option<&'a Archetype> {
        for table in self.table..self.ends.len() {
            let start = if table == self.table { self.variant } else { 0 };
            if offset < self.ends[table] - start {
                return self.find(ArchetypeId {
                    table: TableId(table as u16),
                    variant: VariantId((start + offset) as u16),
                });
            }
            offset -= self.ends[table] - start;
        }
        None
    }

    pub(crate) fn find(&self, id: ArchetypeId) -> Option<&'a Archetype> {
        (usize::from(id.variant) < *self.ends.get(usize::from(id.table))?)
            .then(|| self.storage.archetype(id))
            .flatten()
    }

    pub fn iter(&self) -> Self {
        self.clone()
    }
}

impl<'a> Iterator for ArchetypeIter<'a> {
    type Item = &'a Archetype;

    fn next(&mut self) -> Option<Self::Item> {
        while self.table < self.ends.len() && self.variant == self.ends[self.table] {
            self.table += 1;
            self.variant = 0;
        }
        if self.remaining == 0 {
            return None;
        }
        let id = ArchetypeId {
            table: TableId(self.table as u16),
            variant: VariantId(self.variant as u16),
        };
        self.variant += 1;
        self.remaining -= 1;
        Some(self.storage.archetype(id).expect("已发布原型缺失"))
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        (self.remaining, Some(self.remaining))
    }
}
impl ExactSizeIterator for ArchetypeIter<'_> {}
