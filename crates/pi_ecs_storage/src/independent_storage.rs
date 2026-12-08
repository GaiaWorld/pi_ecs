//! Independent component storage addressed by birth domain and local entity slot.
#[path = "independent_storage_inner.rs"]
mod independent_storage_inner;
use crate::ptr::{OwningPtr, Ptr, PtrMut};
use pi_ecs_types::component::ComponentId;
use pi_ecs_types::entity::Entity;
use pi_ecs_types::error::EcsError;
/// 单组件独立存储接口，调用方先校验身份并准备空间；执行失败直接 panic。
/// 同一独立存储位置的冲突操作由调用者保证不重叠；系统调度的冲突管理负责满足此前提。
/// 查询期间目录形状固定；新槽可以共享追加，整后端维护要求独占借用。
/// 写入必须持有互斥授权；移出必须证明无冲突借用。本后端不做逐槽冲突检测/仲裁。
pub trait IndependentStore {
    /// 返回本存储组件编号，不改变状态。
    fn component(&self) -> ComponentId;
    /// entity 必须为完整键；缺失返回 None，借用期间不得移出/替换该值。
    fn get(&self, entity: Entity) -> Option<Ptr<'_>>;
    /// entity 必须为完整键；缺失返回 None，返回独占借用，不执行类型转换。
    fn get_mut(&mut self, entity: Entity) -> Option<PtrMut<'_>>;
    /// 为新增 entity 预留空间，不安装值；普通容量错误在移动前返回。
    fn prepare(&mut self, entity: Entity) -> Result<(), EcsError>;
    /// entity 为空且已准备，value 类型已校验；消费拥有权，不隐式替换现有值。
    /// 执行失败直接 panic，不返回普通错误或回滚。
    fn insert(&mut self, entity: Entity, value: OwningPtr<'_>);
    /// 移除完整 entity 并返回拥有值；缺失返回 None，不析构移出值、不移动其他实体。
    /// 返回值借用源存储/保护期，必须移交、读取或显式析构；普通 drop 不自动析构未知类型。
    fn remove(&mut self, entity: Entity) -> Option<OwningPtr<'_>>;
}

use crate::{domain_arrays::DomainArrays, raw_arr::SegmentedRawArr};
use pi_arr::Arr;
use pi_ecs_types::change_detection::{ChangeTick, ComponentTicks, ComponentTicksMut};
use std::{alloc::Layout, ptr::NonNull, sync::OnceLock};

/// # 用途
/// 每个实体域独立分配并按需初始化的存储数组。
pub(crate) struct IndependentDomains<A>(DomainArrays<OnceLock<Box<A>>>);
type TickArrays = IndependentDomains<Arr<Option<ChangeTick>>>;

/// Stores one component type by entity key, outside Table and archetype rows.
pub struct IndependentStorage {
    component: ComponentId,
    value_layout: Layout,
    value_offset: usize,
    values: IndependentDomains<SegmentedRawArr>,
    /// # 用途
    /// 启用 Added 追踪时按实体域保存插入 tick。
    pub(crate) added: Option<TickArrays>,
    /// # 用途
    /// 启用 Changed 追踪时按实体域保存修改 tick。
    pub(crate) changed: Option<TickArrays>,
    shutdown_next: Option<u32>,
}

/// Stable view: concurrent appends do not move existing values or ticks.
pub struct IndependentView<'a> {
    set: &'a IndependentStorage,
}

/// Unique authority to initialize one unpublished independent component slot.
pub struct IndependentInsertSlot<'a> {
    set: &'a IndependentStorage,
    key: pi_ecs_types::entity::KeyData,
    slot: NonNull<u8>,
}
