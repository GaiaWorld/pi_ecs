//! Entity keys, positions and ownership counts, partitioned by birth domain.
use crate::domain_arrays::DomainArrays;
use pi_ecs_types::{
    entity::{
        AllocationDomain, DOMAIN_SHIFT, Entity, EntityLocation, Key, KeyData, LOCAL_SLOT_MASK,
        MAX_PARTITIONS, TableId, VariantId, domain_bits, slot_index,
    },
    error::{EcsError, ErrorKind, classified_error},
};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::SeqCst};

type Slots = pi_slot::SlotMap<Entity, EntityRecord, 0>;

/// # 用途
/// 按出生域保存完整代际身份；域 0 与可选的域 1 内嵌，其余域单独分配。
pub struct EntityStore {
    slots: DomainArrays<Slots>,
}

struct EntityRecord {
    location: Position,
    strong: AtomicU32,
    weak: AtomicU32,
}

// Positions span three words. A sequence counter prevents readers from seeing a
// mixture of two positions. Readers never take a lock; the writer only touches one slot.
struct Position {
    sequence: AtomicU64,
    partition_row: AtomicU32,
    table_row: AtomicU32,
    archetype: AtomicU32,
}

impl Position {
    fn encode(location: EntityLocation) -> [u32; 3] {
        if location.is_null() {
            return [u32::MAX; 3];
        }
        let id = location.archetype();
        [
            (location.partition().0 << DOMAIN_SHIFT) | location.archetype_row().index(),
            location.table_row(),
            (u32::from(id.table.0) << 16) | u32::from(id.variant.0),
        ]
    }

    fn new(location: EntityLocation) -> Self {
        let [partition_row, table_row, archetype] = Self::encode(location);
        Self {
            sequence: AtomicU64::new(0),
            partition_row: AtomicU32::new(partition_row),
            table_row: AtomicU32::new(table_row),
            archetype: AtomicU32::new(archetype),
        }
    }

    fn load(&self) -> EntityLocation {
        loop {
            let version = self.sequence.load(SeqCst);
            if version & 1 != 0 {
                std::hint::spin_loop();
                continue;
            }
            let partition_row = self.partition_row.load(SeqCst);
            let table_row = self.table_row.load(SeqCst);
            let archetype = self.archetype.load(SeqCst);
            if self.sequence.load(SeqCst) != version {
                continue;
            }
            return if archetype == u32::MAX {
                EntityLocation::NULL
            } else {
                EntityLocation::from_parts(
                    partition_row >> DOMAIN_SHIFT,
                    partition_row & LOCAL_SLOT_MASK,
                    table_row,
                    TableId((archetype >> 16) as u16),
                    VariantId(archetype as u16),
                )
            };
        }
    }

    fn store(&self, location: EntityLocation) {
        let [partition_row, table_row, archetype] = Self::encode(location);
        let version = self.sequence.load(SeqCst);
        let next = version.checked_add(2).expect("实体位置更新序号耗尽");
        assert_eq!(version & 1, 0, "实体位置写入重叠");
        assert!(
            self.sequence
                .compare_exchange(version, version + 1, SeqCst, SeqCst)
                .is_ok(),
            "实体位置写入重叠"
        );
        self.partition_row.store(partition_row, SeqCst);
        self.table_row.store(table_row, SeqCst);
        self.archetype.store(archetype, SeqCst);
        self.sequence.store(next, SeqCst);
    }
}

impl EntityStore {
    /// # 用途
    /// 创建指定数量的出生域；域号范围为 0..domains。
    pub fn new(domains: usize) -> Result<Self, EcsError> {
        if !(1..=MAX_PARTITIONS).contains(&domains) {
            return Err(error(ErrorKind::InvalidInput, "分区数量超出允许范围"));
        }
        Ok(Self {
            slots: DomainArrays::with_domains(domains, Slots::new),
        })
    }

    fn map(&self, domain: u32) -> Result<&Slots, EcsError> {
        self.slots
            .domain(domain as usize)
            .ok_or_else(|| error(ErrorKind::InvalidInput, "出生分区超出已配置分区数"))
    }

    fn record(&self, entity: Entity) -> Result<&EntityRecord, EcsError> {
        self.map(domain_bits(&entity))?
            .get(local_key(entity))
            .map(|(record, _)| record)
            .ok_or_else(|| error(ErrorKind::NotFound, "实体身份无效或代际已失效"))
    }

    /// # 用途
    /// 在出生域分配完整实体键，初始 strong=1、weak=0；空位置表示尚未发布。
    pub fn allocate(
        &self,
        domain: AllocationDomain,
        location: EntityLocation,
    ) -> Result<Entity, EcsError> {
        let writer = self
            .map(domain.0)?
            .try_insert_if(|index| index <= LOCAL_SLOT_MASK)
            .map_err(|_| error(ErrorKind::ResourceExhausted, "出生分区本地槽容量耗尽"))?;
        let entity = external(domain.0, writer.key());
        if entity.data().as_ffi() == u64::MAX {
            return Err(error(ErrorKind::ResourceExhausted, "实体键与空键冲突"));
        }
        writer.insert(EntityRecord {
            location: Position::new(location),
            strong: AtomicU32::new(1),
            weak: AtomicU32::new(0),
        });
        Ok(entity)
    }

    /// # 用途
    /// 按完整代际键读取当前位置；空位置不可见，待销毁但未隐藏的位置仍可见。
    pub fn locate(&self, entity: Entity) -> Option<EntityLocation> {
        let (record, _) = self
            .slots
            .domain(domain_bits(&entity) as usize)?
            .get(local_key(entity))?;
        let location = record.location.load();
        (!location.is_null()).then_some(location)
    }

    /// # 用途
    /// 更新活实体的非空位置，保持完整键不变；调用者串行化同槽的生命周期写入。
    pub fn relocate(&self, entity: Entity, location: EntityLocation) -> Result<(), EcsError> {
        let record = self.record(entity)?;
        if record.strong.load(SeqCst) == 0 || record.location.load().is_null() {
            return Err(error(ErrorKind::InvalidState, "实体不可结构迁移"));
        }
        if location.is_null() {
            return Err(error(ErrorKind::InvalidInput, "结构迁移目标不可为空"));
        }
        record.location.store(location);
        Ok(())
    }

    /// # 用途
    /// 整理时修复已发布行；允许 strong=0 的待收束实体保持可见。
    pub fn repair_location(&mut self, entity: Entity, location: EntityLocation) {
        let record = self.record(entity).expect("整理返回失效实体");
        assert!(!record.location.load().is_null() && !location.is_null());
        record.location.store(location);
    }

    /// # 用途
    /// 在物理行完成后发布此前分配的临时实体。
    pub fn publish_insert(&self, entity: Entity, location: EntityLocation) {
        let record = self.record(entity).expect("未发布身份缺失");
        assert_eq!(self.counts(entity), Some((1, 0)));
        assert!(record.location.load().is_null() && !location.is_null());
        record.location.store(location);
    }

    /// # 用途
    /// 撤销未发布、且未向任何调用方暴露其键的临时分配。
    /// # Safety
    /// 必须排除并发访问该槽，包括按猜测键查找的访问。
    pub unsafe fn discard_unpublished_insert(&self, entity: Entity) {
        assert_eq!(self.counts(entity), Some((1, 0)));
        assert!(self.locate(entity).is_none());
        let map = self.map(domain_bits(&entity)).expect("临时实体域缺失");
        unsafe { map.remove_shared(local_key(entity)) }.expect("临时实体必须只撤销一次");
    }

    /// # 用途
    /// 为已发布且未归零的实体原子增持；归零和计数溢出均不改变状态。
    pub fn acquire_strong(&self, entity: Entity) -> Result<(), EcsError> {
        let record = self.record(entity)?;
        if record.location.load().is_null() {
            return Err(error(ErrorKind::InvalidState, "实体不可增持强引用"));
        }
        record
            .strong
            .fetch_update(
                SeqCst,
                SeqCst,
                |n| if n == 0 { None } else { n.checked_add(1) },
            )
            .map(|_| ())
            .map_err(|n| {
                if n == 0 {
                    error(ErrorKind::InvalidState, "实体不可增持强引用")
                } else {
                    error(ErrorKind::ResourceExhausted, "实体强引用计数溢出")
                }
            })
    }

    /// # 用途
    /// 交还一份强引用；只有完成 1→0 的调用返回 true。
    pub fn release_strong(&self, entity: Entity) -> Result<bool, EcsError> {
        decrement(&self.record(entity)?.strong)
    }

    /// # 用途
    /// 为尚未隐藏的实体增加一份弱引用，溢出时计数不变。
    pub fn acquire_weak(&self, entity: Entity) -> Result<(), EcsError> {
        let record = self.record(entity)?;
        if record.location.load().is_null() {
            return Err(error(ErrorKind::InvalidState, "实体不可增持弱引用"));
        }
        record
            .weak
            .fetch_update(SeqCst, SeqCst, |n| n.checked_add(1))
            .map(|_| ())
            .map_err(|_| error(ErrorKind::ResourceExhausted, "实体弱引用计数溢出"))
    }

    /// # 用途
    /// 交还弱引用；最后一份弱引用在隐藏后释放时登记回收候选。
    pub fn release_weak(&self, entity: Entity) -> Result<bool, EcsError> {
        let record = self.record(entity)?;
        Ok(decrement(&record.weak)?
            && record.strong.load(SeqCst) == 0
            && record.location.load().is_null())
    }

    /// # 用途
    /// 读取两个计数；它们分别是原子观察值，不保证同一瞬间的快照。
    pub fn counts(&self, entity: Entity) -> Option<(u32, u32)> {
        let (record, _) = self
            .slots
            .domain(domain_bits(&entity) as usize)?
            .get(local_key(entity))?;
        Some((record.strong.load(SeqCst), record.weak.load(SeqCst)))
    }

    /// # 用途
    /// 在销毁收束中隐藏 strong=0 的位置，并返回旧位置；调用者串行化生命周期写入。
    pub fn begin_destroy(&self, entity: Entity) -> Result<EntityLocation, EcsError> {
        let record = self.record(entity)?;
        let location = record.location.load();
        if record.strong.load(SeqCst) != 0 || location.is_null() {
            return Err(error(ErrorKind::InvalidState, "实体不在待销毁位置状态"));
        }
        record.location.store(EntityLocation::NULL);
        Ok(location)
    }

    /// # 用途
    /// 在当前实体清理完成后判断是否登记回收候选；不立即回收。
    pub fn finish_destroy(&self, entity: Entity) -> Result<bool, EcsError> {
        let record = self.record(entity)?;
        if record.strong.load(SeqCst) != 0 || !record.location.load().is_null() {
            return Err(error(ErrorKind::InvalidState, "实体尚未隐藏或仍有强引用"));
        }
        Ok(record.weak.load(SeqCst) == 0)
    }

    /// # 用途
    /// 仅在级联清理结束后回收空位置、零计数的完整键。
    pub fn remove(&mut self, entity: Entity) -> bool {
        if self.locate(entity).is_some() || self.counts(entity) != Some((0, 0)) {
            return false;
        }
        let domain = domain_bits(&entity) as usize;
        let map = self.slots.domain_mut(domain);
        map.and_then(|map| map.remove(local_key(entity))).is_some()
    }

    /// # 用途
    /// 在关闭清偿后释放身份目录。
    pub fn clear_for_shutdown(&mut self) {
        *self = Self::new(1).expect("零号出生域必定有效");
    }

    /// # 用途
    /// 仅用于 Core 边界测试注入计数，调用者须保证不影响存活对象的责任。
    #[doc(hidden)]
    pub unsafe fn set_strong_for_test(&self, entity: Entity, count: u32) {
        self.record(entity).unwrap().strong.store(count, SeqCst);
    }

    /// # 用途
    /// 仅用于 Core 边界测试注入计数，调用者须保证不影响存活对象的责任。
    #[doc(hidden)]
    pub unsafe fn set_weak_for_test(&self, entity: Entity, count: u32) {
        self.record(entity).unwrap().weak.store(count, SeqCst);
    }
}

fn decrement(count: &AtomicU32) -> Result<bool, EcsError> {
    count
        .fetch_update(SeqCst, SeqCst, |n| n.checked_sub(1))
        .map(|n| n == 1)
        .map_err(|_| error(ErrorKind::InvalidState, "实体引用计数已归零"))
}
fn error(kind: ErrorKind, message: &str) -> EcsError {
    classified_error(kind, message)
}
fn external(birth: u32, local: Entity) -> Entity {
    Entity::from(KeyData::new(
        (birth << DOMAIN_SHIFT) | local.data().index(),
        local.data().version(),
    ))
}
fn local_key(entity: Entity) -> Entity {
    Entity::from(KeyData::new(slot_index(&entity), entity.data().version()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use pi_ecs_types::entity::{AllocationDomain, MAX_PARTITIONS, domain_bits, slot_index};

    fn location() -> EntityLocation {
        // SAFETY: EntityLocation is repr(C) over three u32 fields; all bit patterns are valid.
        unsafe { std::mem::zeroed() }
    }

    #[test]
    fn partitions_are_isolated_and_versions_advance() {
        let mut store = EntityStore::new(2).unwrap();
        let zero = AllocationDomain(0);
        let one = AllocationDomain(1);

        let first = store.allocate(zero, location()).unwrap();
        let other_partition = store.allocate(one, location()).unwrap();
        let second = store.allocate(zero, location()).unwrap();

        let first_slot = 0;
        assert_eq!(domain_bits(&first), 0);
        assert_eq!(slot_index(&first), first_slot);
        assert_eq!(domain_bits(&other_partition), 1);
        assert_eq!(slot_index(&other_partition), first_slot);
        assert_eq!(domain_bits(&second), 0);
        assert_eq!(slot_index(&second), first_slot + 1);
        use pi_ecs_types::entity::Key;
        assert_eq!(first.data().version(), 1);
        assert_eq!(store.locate(first), Some(location()));

        assert_eq!(store.counts(first), Some((1, 0)));
        store.acquire_strong(first).unwrap();
        assert_eq!(store.counts(first), Some((2, 0)));
        assert!(!store.release_strong(first).unwrap());
        assert!(store.release_strong(first).unwrap());
        assert_eq!(store.counts(first), Some((0, 0)));
        assert!(store.acquire_strong(first).is_err());

        store.acquire_weak(first).unwrap();
        assert_eq!(store.counts(first), Some((0, 1)));
        let reclaim = store.release_weak(first).unwrap();
        assert!(!reclaim);
        assert_eq!(store.counts(first), Some((0, 0)));

        {
            assert_eq!(store.begin_destroy(first).unwrap(), location());
            assert_eq!(store.locate(first), None);
            assert!(store.finish_destroy(first).unwrap());
            assert!(store.remove(first));
        }
        assert_eq!(store.locate(first), None);

        let reused = store.allocate(zero, location()).unwrap();
        assert_eq!(slot_index(&reused), first_slot);
        assert_ne!(reused, first);
        assert_eq!(reused.data().version(), 3);
        assert_eq!(store.locate(first), None);
        assert_eq!(store.locate(reused), Some(location()));
    }

    #[test]
    fn rejects_invalid_partition_and_domain() {
        assert!(EntityStore::new(0).is_err());
        assert!(EntityStore::new(MAX_PARTITIONS + 1).is_err());

        let mut store = EntityStore::new(1).unwrap();
        assert!(store.allocate(AllocationDomain(1), location()).is_err());
    }
}

#[cfg(test)]
mod identity_tests {
    use super::*;

    #[cfg(not(target_family = "wasm"))]
    #[test]
    fn concurrent_releases_report_one_final_owner() {
        let mut store = EntityStore::new(3).unwrap();
        let entity = store.allocate(AllocationDomain(2), location(0)).unwrap();
        for _ in 1..8 {
            store.acquire_strong(entity).unwrap();
        }
        let zeroes = std::thread::scope(|scope| {
            let readers: Vec<_> = (0..8)
                .map(|_| scope.spawn(|| store.release_strong(entity).unwrap()))
                .collect();
            readers
                .into_iter()
                .map(|reader| reader.join().unwrap())
                .filter(|&zero| zero)
                .count()
        });
        assert_eq!(zeroes, 1);
        assert!(store.acquire_strong(entity).is_err());
        assert_eq!(store.begin_destroy(entity).unwrap(), location(0));
        assert!(store.finish_destroy(entity).unwrap());
        assert!(store.remove(entity));
    }

    #[cfg(not(target_family = "wasm"))]
    #[test]
    fn point_lookup_never_combines_words_from_different_positions() {
        let store = EntityStore::new(1).unwrap();
        let first = location(0);
        let second = EntityLocation::from_parts(9, 8, 7, TableId(6), VariantId(5));
        let entity = store.allocate(AllocationDomain(0), first).unwrap();
        std::thread::scope(|scope| {
            scope.spawn(|| {
                for _ in 0..10_000 {
                    store.relocate(entity, second).unwrap();
                    store.relocate(entity, first).unwrap();
                }
            });
            for _ in 0..10_000 {
                let found = store.locate(entity).unwrap();
                assert!(found == first || found == second);
            }
        });
    }

    fn location(partition: u32) -> EntityLocation {
        EntityLocation::from_parts(
            partition,
            7,
            11,
            pi_ecs_types::entity::TableId(2),
            pi_ecs_types::entity::VariantId(3),
        )
    }

    #[test]
    fn checked_count_exhaustion_preserves_identity_and_both_counts() {
        use pi_ecs_types::error::ErrorKind;
        let mut store = EntityStore::new(1).unwrap();
        let entity = store.allocate(AllocationDomain(0), location(0)).unwrap();
        // Boundary fixture only: exercising u32::MAX acquisitions would obscure this contract.
        unsafe {
            store.set_strong_for_test(entity, u32::MAX);
            store.set_weak_for_test(entity, u32::MAX);
        }
        assert_eq!(
            *store.acquire_strong(entity).unwrap_err().current_context(),
            ErrorKind::ResourceExhausted
        );
        assert_eq!(
            *store.acquire_weak(entity).unwrap_err().current_context(),
            ErrorKind::ResourceExhausted
        );
        assert_eq!(store.counts(entity), Some((u32::MAX, u32::MAX)));
        assert_eq!(store.locate(entity), Some(location(0)));
        assert!(!store.release_strong(entity).unwrap());
        assert!(!store.release_weak(entity).unwrap());
        assert_eq!(store.counts(entity), Some((u32::MAX - 1, u32::MAX - 1)));
    }

    #[test]
    fn invalid_keys_never_mutate_live_records() {
        use pi_ecs_types::error::ErrorKind;
        let mut store = EntityStore::new(1).unwrap();
        let entity = store.allocate(AllocationDomain(0), location(0)).unwrap();
        let wrong_version = Entity::from(KeyData::new(
            entity.data().index(),
            entity.data().version() + 2,
        ));
        let wrong_birth = external(1, local_key(entity));
        for (invalid, kind) in [
            (wrong_version, ErrorKind::NotFound),
            (wrong_birth, ErrorKind::InvalidInput),
        ] {
            assert_eq!(store.locate(invalid), None);
            assert_eq!(store.counts(invalid), None);
            assert_eq!(
                *store.acquire_strong(invalid).unwrap_err().current_context(),
                kind
            );
            assert_eq!(
                *store.acquire_weak(invalid).unwrap_err().current_context(),
                kind
            );
            assert_eq!(
                *store.release_strong(invalid).unwrap_err().current_context(),
                kind
            );
            assert_eq!(
                *store.release_weak(invalid).unwrap_err().current_context(),
                kind
            );
            assert_eq!(
                *store
                    .relocate(invalid, location(0))
                    .unwrap_err()
                    .current_context(),
                kind
            );
            assert_eq!(
                *store.begin_destroy(invalid).unwrap_err().current_context(),
                kind
            );
            assert_eq!(
                *store.finish_destroy(invalid).unwrap_err().current_context(),
                kind
            );
            assert!(!store.remove(invalid));
            assert_eq!(store.counts(entity), Some((1, 0)));
            assert_eq!(store.locate(entity), Some(location(0)));
        }
        assert_eq!(
            *store.release_weak(entity).unwrap_err().current_context(),
            ErrorKind::InvalidState
        );
        store.release_strong(entity).unwrap();
        assert_eq!(
            *store.release_strong(entity).unwrap_err().current_context(),
            ErrorKind::InvalidState
        );
        assert_eq!(
            *store.acquire_strong(entity).unwrap_err().current_context(),
            ErrorKind::InvalidState
        );
        assert_eq!(store.counts(entity), Some((0, 0)));
        assert_eq!(store.locate(entity), Some(location(0)));
    }

    #[test]
    fn explicit_reclaim_order_is_partition_local_lifo_without_sorting() {
        let mut store = EntityStore::new(2).unwrap();
        let first = store.allocate(AllocationDomain(0), location(0)).unwrap();
        let second = store.allocate(AllocationDomain(0), location(0)).unwrap();
        let third = store.allocate(AllocationDomain(0), location(0)).unwrap();
        let other = store.allocate(AllocationDomain(1), location(1)).unwrap();
        // Deliberately non-key order; the identity seam recycles precisely the supplied slot.
        for entity in [second, other, third, first] {
            store.release_strong(entity).unwrap();
            store.begin_destroy(entity).unwrap();
            assert!(store.finish_destroy(entity).unwrap());
            assert!(store.remove(entity));
        }
        let reused_other = store.allocate(AllocationDomain(1), location(1)).unwrap();
        assert_eq!(slot_index(&reused_other), slot_index(&other));
        for old in [first, third, second] {
            let new = store.allocate(AllocationDomain(0), location(0)).unwrap();
            assert_eq!(slot_index(&new), slot_index(&old));
            assert_ne!(new, old);
            assert_eq!(store.locate(old), None);
            assert_eq!(store.counts(new), Some((1, 0)));
        }
        // Ordinary reuse advances the generation; truncation/wraparound are dependency limits.
        assert_eq!(store.locate(other), None);
    }

    #[test]
    fn destruction_hides_once_retains_weak_and_reclaims_only_at_boundary() {
        let mut store = EntityStore::new(1).unwrap();
        let entity = store.allocate(AllocationDomain(0), location(0)).unwrap();
        assert!(store.begin_destroy(entity).is_err());
        assert!(store.finish_destroy(entity).is_err());
        assert!(!store.remove(entity));
        store.acquire_weak(entity).unwrap();
        store.release_strong(entity).unwrap();
        assert!(store.finish_destroy(entity).is_err());
        assert!(!store.remove(entity));
        assert_eq!(store.begin_destroy(entity).unwrap(), location(0));
        assert_eq!(store.locate(entity), None);
        assert!(store.begin_destroy(entity).is_err());
        assert!(!store.finish_destroy(entity).unwrap());
        assert!(!store.remove(entity));
        assert_eq!(store.counts(entity), Some((0, 1)));
        assert!(store.release_weak(entity).unwrap());
        assert_eq!(store.counts(entity), Some((0, 0)));
        assert!(store.remove(entity));
        assert!(!store.remove(entity));
        assert_eq!(store.counts(entity), None);
        assert!(store.begin_destroy(entity).is_err());
        assert!(store.finish_destroy(entity).is_err());
        let reused = store.allocate(AllocationDomain(0), location(0)).unwrap();
        assert_eq!(slot_index(&reused), slot_index(&entity));
        assert_ne!(reused, entity);
        assert_eq!(store.locate(entity), None);
        assert_eq!(store.locate(reused), Some(location(0)));
        store.release_strong(reused).unwrap();
        store.begin_destroy(reused).unwrap();
        assert!(store.finish_destroy(reused).unwrap());
        assert_eq!(store.counts(reused), Some((0, 0)));
        assert!(store.remove(reused));
    }

    #[test]
    fn weak_zero_only_proposes_reclaim_after_hiding() {
        let mut store = EntityStore::new(1).unwrap();
        let entity = store.allocate(AllocationDomain(0), location(0)).unwrap();
        assert!(store.release_weak(entity).is_err());
        store.acquire_weak(entity).unwrap();
        assert!(!store.release_weak(entity).unwrap());
        store.release_strong(entity).unwrap();
        store.acquire_weak(entity).unwrap();
        assert!(!store.release_weak(entity).unwrap());
        store.acquire_weak(entity).unwrap();
        assert_eq!(store.begin_destroy(entity).unwrap(), location(0));
        assert!(store.acquire_weak(entity).is_err());
        assert!(store.release_weak(entity).unwrap());
        assert!(store.release_weak(entity).is_err());
        assert_eq!(store.counts(entity), Some((0, 0)));
    }

    #[test]
    fn strong_zero_is_visible_but_cannot_revive_or_relocate() {
        let mut store = EntityStore::new(1).unwrap();
        let entity = store.allocate(AllocationDomain(0), location(0)).unwrap();
        store.acquire_strong(entity).unwrap();
        assert_eq!(store.counts(entity), Some((2, 0)));
        assert!(!store.release_strong(entity).unwrap());
        assert!(store.release_strong(entity).unwrap());
        assert_eq!(store.locate(entity), Some(location(0)));
        assert!(store.acquire_strong(entity).is_err());
        assert!(store.release_strong(entity).is_err());
        assert!(store.relocate(entity, location(1)).is_err());
        assert_eq!(store.counts(entity), Some((0, 0)));
        assert_eq!(store.locate(entity), Some(location(0)));
        let hidden = store
            .allocate(AllocationDomain(0), EntityLocation::NULL)
            .unwrap();
        assert!(store.acquire_strong(hidden).is_err());
        assert_eq!(store.counts(hidden), Some((1, 0)));
    }

    #[test]
    fn full_identity_is_partitioned_and_relocation_preserves_birth() {
        let mut store = EntityStore::new(MAX_PARTITIONS).unwrap();
        let first = store.allocate(AllocationDomain(0), location(0)).unwrap();
        for birth in 1..MAX_PARTITIONS as u32 {
            let entity = store
                .allocate(AllocationDomain(birth), location(birth))
                .unwrap();
            assert_eq!(slot_index(&entity), slot_index(&first));
            assert_eq!(domain_bits(&entity), birth);
            assert_eq!(store.locate(entity), Some(location(birth)));
            store.relocate(entity, location(0)).unwrap();
            assert_eq!(domain_bits(&entity), birth);
            assert_eq!(store.locate(entity), Some(location(0)));
            assert_eq!(store.locate(first), Some(location(0)));
        }
        let wrong_version = Entity::from(KeyData::new(
            first.data().index(),
            first.data().version() + 2,
        ));
        assert_eq!(store.locate(wrong_version), None);
        assert!(store.relocate(wrong_version, location(1)).is_err());
        assert!(store.relocate(first, EntityLocation::NULL).is_err());
        assert_eq!(store.locate(first), Some(location(0)));
        let hidden = store
            .allocate(AllocationDomain(0), EntityLocation::NULL)
            .unwrap();
        assert_eq!(store.locate(hidden), None);
        assert!(store.relocate(hidden, location(0)).is_err());
    }
}
