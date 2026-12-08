//! Entity keys, positions and ownership counts, partitioned by birth domain.
#[path = "entity_store_inner.rs"]
mod entity_store_inner;

use crate::domain_arrays::DomainArrays;
use pi_ecs_types::{
    entity::{AllocationDomain, Entity, EntityLocation},
    error::EcsError,
};
use std::sync::atomic::{AtomicU32, AtomicU64};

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

impl EntityStore {
    /// # 用途
    /// 创建指定数量的出生域；域号范围为 0..domains。
    pub fn new(domains: usize) -> Result<Self, EcsError> {
        Self::new_inner(domains)
    }

    /// # 用途
    /// 在出生域分配完整实体键，初始 strong=1、weak=0；空位置表示尚未发布。
    pub fn allocate(
        &self,
        domain: AllocationDomain,
        location: EntityLocation,
    ) -> Result<Entity, EcsError> {
        self.allocate_inner(domain, location)
    }

    /// # 用途
    /// 按完整代际键读取当前位置；空位置不可见，待销毁但未隐藏的位置仍可见。
    pub fn locate(&self, entity: Entity) -> Option<EntityLocation> {
        self.locate_inner(entity)
    }

    /// # 用途
    /// 更新活实体的非空位置，保持完整键不变；调用者串行化同槽的生命周期写入。
    pub fn relocate(&self, entity: Entity, location: EntityLocation) -> Result<(), EcsError> {
        self.relocate_inner(entity, location)
    }

    /// # 用途
    /// 整理时修复已发布行；允许 strong=0 的待收束实体保持可见。
    pub fn repair_location(&mut self, entity: Entity, location: EntityLocation) {
        self.repair_location_inner(entity, location)
    }

    /// # 用途
    /// 在物理行完成后发布此前分配的临时实体。
    pub fn publish_insert(&self, entity: Entity, location: EntityLocation) {
        self.publish_insert_inner(entity, location)
    }

    /// # 用途
    /// 撤销未发布、且未向任何调用方暴露其键的临时分配。
    /// # Safety
    /// 必须排除并发访问该槽，包括按猜测键查找的访问。
    pub unsafe fn discard_unpublished_insert(&self, entity: Entity) {
        unsafe { self.discard_unpublished_insert_inner(entity) }
    }

    /// # 用途
    /// 为已发布且未归零的实体原子增持；归零和计数溢出均不改变状态。
    pub fn acquire_strong(&self, entity: Entity) -> Result<(), EcsError> {
        self.acquire_strong_inner(entity)
    }

    /// # 用途
    /// 交还一份强引用；只有完成 1→0 的调用返回 true。
    pub fn release_strong(&self, entity: Entity) -> Result<bool, EcsError> {
        self.release_strong_inner(entity)
    }

    /// # 用途
    /// 为尚未隐藏的实体增加一份弱引用，溢出时计数不变。
    pub fn acquire_weak(&self, entity: Entity) -> Result<(), EcsError> {
        self.acquire_weak_inner(entity)
    }

    /// # 用途
    /// 交还弱引用；最后一份弱引用在隐藏后释放时登记回收候选。
    pub fn release_weak(&self, entity: Entity) -> Result<bool, EcsError> {
        self.release_weak_inner(entity)
    }

    /// # 用途
    /// 读取两个计数；它们分别是原子观察值，不保证同一瞬间的快照。
    pub fn counts(&self, entity: Entity) -> Option<(u32, u32)> {
        self.counts_inner(entity)
    }

    /// # 用途
    /// 在销毁收束中隐藏 strong=0 的位置，并返回旧位置；调用者串行化生命周期写入。
    pub fn begin_destroy(&self, entity: Entity) -> Result<EntityLocation, EcsError> {
        self.begin_destroy_inner(entity)
    }

    /// # 用途
    /// 在当前实体清理完成后判断是否登记回收候选；不立即回收。
    pub fn finish_destroy(&self, entity: Entity) -> Result<bool, EcsError> {
        self.finish_destroy_inner(entity)
    }

    /// # 用途
    /// 仅在级联清理结束后回收空位置、零计数的完整键。
    pub fn remove(&mut self, entity: Entity) -> bool {
        self.remove_inner(entity)
    }

    /// # 用途
    /// 在关闭清偿后释放身份目录。
    pub fn clear_for_shutdown(&mut self) {
        self.clear_for_shutdown_inner()
    }

    /// # 用途
    /// 仅用于 Core 边界测试注入计数，调用者须保证不影响存活对象的责任。
    /// # Safety
    /// 调用方必须保证注入计数不会破坏活实体的所有权和生命周期。
    #[doc(hidden)]
    pub unsafe fn set_strong_for_test(&self, entity: Entity, count: u32) {
        unsafe { self.set_strong_for_test_inner(entity, count) }
    }

    /// # 用途
    /// 仅用于 Core 边界测试注入计数，调用者须保证不影响存活对象的责任。
    /// # Safety
    /// 调用方必须保证注入计数不会破坏活实体的所有权和生命周期。
    #[doc(hidden)]
    pub unsafe fn set_weak_for_test(&self, entity: Entity, count: u32) {
        unsafe { self.set_weak_for_test_inner(entity, count) }
    }
}
