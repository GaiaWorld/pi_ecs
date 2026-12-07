//! 即时结构迁移：准备原型与槽映射，再按实体认领和提交。
use crate::{archetype::ComponentStorage, component::ComponentId};
use pi_ecs_types::{entity::Entity, error::EcsError};
#[path = "structural_change_inner.rs"]
mod structural_change_inner;

/// # 用途
/// 未发布的组件写入前缀；解栈时清偿已初始化的值。
pub(crate) struct UnpublishedBundle<'w> {
    /// # 用途
    /// 同源运行会话，用于按原策略释放值。
    pub(crate) world: crate::unsafe_world_cell::UnsafeWorldCell<'w>,
    /// # 用途
    /// 插入暂存的实体身份；迁移没有新身份。
    pub(crate) provisional_entity: Option<Entity>,
    /// # 用途
    /// 按 Bundle 写入顺序排列的未发布槽。
    pub(crate) slots: Vec<(ComponentId, std::ptr::NonNull<u8>)>,
    /// # 用途
    /// 已初始化的 slots 前缀长度；发布时清零以移交所有权。
    pub(crate) written: usize,
}

/// # 用途
/// 不可回滚的所有权移交区间；内部不变量失败时停止并中止进程。
pub(crate) struct IncompleteRemoval<'a> {
    /// # 用途
    /// 同源 World 的停止状态。
    pub(crate) access: &'a crate::world::AccessState,
}

/// # 用途
/// 执行期间防止 panic 后继续使用同一 World。
pub(crate) struct RemovalGuard<'a> {
    /// # 用途
    /// 同源 World 的停止状态。
    pub(crate) access: &'a crate::world::AccessState,
    /// # 用途
    /// 是否已进入需要停机保护的区间；成功结束后解除。
    pub(crate) armed: bool,
}

/// # 用途
/// 持有已移出但尚未交给通知或析构的组件。
struct DetachedComponents<'a, 'w> {
    /// 同源 World 的释放上下文。
    cell: crate::unsafe_world_cell::UnsafeWorldCell<'w>,
    /// 组件元数据和唯一待清偿地址；地址为空表示责任已移交。
    values: Vec<(
        &'a crate::component::ComponentInfo,
        Option<std::ptr::NonNull<u8>>,
    )>,
}

/// # 用途
/// 在冻结布局上准备源到目标的槽映射，不发布原型、不认领实体行。
pub(crate) fn prepare_alter(
    registry: &crate::registry::TypeRegistry,
    storage: &pi_ecs_storage::storage::WorldStorage,
    source: &crate::archetype::Archetype,
    added: &[ComponentId],
    removed: &[ComponentId],
) -> Result<crate::alter::AlterPlan, EcsError> {
    structural_change_inner::prepare_alter_inner(registry, storage, source, added, removed)
}

/// # 用途
/// 按实体当前位置选择迁移方案，准备所有目标槽后转移并立即发布。
/// # Safety
/// cell 与实体、输入值和预备映射同源；调用者独占迁移源及其冲突的访问。
/// prepared 存在时须由同 World 的冻结布局及本次增删集合生成。
pub(crate) unsafe fn execute_alter<B: crate::bundle::Bundle>(
    cell: crate::unsafe_world_cell::UnsafeWorldCell<'_>,
    entity: Entity,
    added: &[ComponentId],
    values: B,
    removed: &[ComponentId],
    tick: crate::change_detection::ChangeTick,
    host: bool,
    prepared: Option<&crate::alter::AlterPlan>,
) -> Result<(), EcsError> {
    unsafe {
        structural_change_inner::execute_alter_inner(
            cell, entity, added, values, removed, tick, host, prepared,
        )
    }
}

/// # 用途
/// 一个源组件的槽迁移描述；不拥有组件值，目标缺失表示移除。
#[derive(Clone)]
pub(crate) struct TransferComponent {
    /// # 用途
    /// 源组件编号。
    pub(crate) component: ComponentId,
    /// # 用途
    /// 源原型内的槽来源。
    pub(crate) source: ComponentStorage,
    /// # 用途
    /// 目标原型内的槽来源，None 表示移除。
    pub(crate) target: Option<ComponentStorage>,
}
