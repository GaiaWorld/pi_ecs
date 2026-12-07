//! 宿主实体操作会话；与 access::EntityScope 的查询范围声明不同。
use crate::{
    component::{Component, ComponentId, ComponentRead, ComponentWrite},
    owned_entity::OwnedEntity,
};
use pi_ecs_types::{
    entity::{AllocationDomain, Entity},
    error::EcsError,
};
#[path = "entity_scope_inner.rs"]
mod entity_scope_inner;

/// # 用途
/// 由 World::entity_scope 建立的受限操作会话，不可独立构造或取得整份 World。
/// 's 绑定临时拥有责任的作用域；组件结果仅绑定操作短借用，不阻止拥有引用跨操作保留。
/// 从宿主独占根派生同源受限能力；仅在操作时投影组件/节点等字段，不还原整 World 引用。
/// 普通值析构、内置责任释放及回调不持有实体槽引用。
/// 所有公开操作先校验会话仍在 Maintaining；Stopped 或不属于本会话时返回 EcsError，
/// 不定位实体、不借身份表、不消费 tick、不访问组件；消费型输入仍须正常交还未安装责任。
/// 普通输入错误不标停；首次创建修改后的不可恢复失败先标停再 panic，后续操作不得继续。
pub struct EntityScope<'s> {
    /// 本 World 不复用身份，用于拒绝跨 World 引用/请求转交。
    pub(crate) entities: &'s crate::entity_store::EntityStore,
    /// strong 归零仅登记，不在临时引用 Drop 中物理销毁。
    pub(crate) pending_destruction: &'s crate::destruction::PendingDestruction,
    /// 宿主独占根派生的同源能力；不与长期独占字段引用共存，组件结果仅占用操作短借用。
    pub(crate) world: crate::unsafe_world_cell::UnsafeWorldCell<'s>,
    /// 与外层会话共用的状态字段；操作只检查或将其置 Stopped，不能解锁或恢复 Idle。
    pub(crate) access: &'s crate::world::AccessState,
    /// 本次点查已验证的声明；结果存活时独占短借用阻止替换。
    pub(crate) point_declaration: Option<crate::access::AccessDeclaration>,
}

#[cfg(test)]
mod compile_checks {
    use super::*;
    use crate::world::World;
    // 仅编译验证最高壳入口的寿命组合；运行时行为由独立测试覆盖。
    fn transfer_queue_to_insert(
        world: &mut World,
        owner: Entity,
        domain: AllocationDomain,
    ) -> Result<Option<Entity>, EcsError> {
        world.entity_scope(|scope| {
            let owned = {
                let Some(mut queue) =
                    scope.get_mut::<crate::entity_container::EntityQueue<()>>(owner)?
                else {
                    return Ok(None);
                };
                queue.pop_front()?
            };
            let Some(owned) = owned else {
                return Ok(None);
            };
            let values = crate::bundle_input::StrongArrayInput::<1, ()>::new([owned])
                .map_err(|rejected| rejected.error)?;
            let created = scope.insert(domain, values)?;
            let id = created.entity();
            drop(created);
            Ok(Some(id))
        })
    }
    fn acquire_then_change(
        world: &mut World,
        entity: Entity,
        target: Entity,
        removed: &[ComponentId],
    ) -> Result<(), EcsError> {
        world.entity_scope(|scope| {
            let owned = scope.try_acquire(target)?;
            let added = crate::bundle_input::StrongArrayInput::<1, ()>::new([owned])
                .map_err(|rejected| rejected.error)?;
            scope.change_archetype(entity, added, removed)
        })
    }
    // 编译验证混合输入保留作用域寿命：取得 weak 后不保留 strong 对象的借用。
    fn mixed_inputs(
        world: &mut World,
        target: Entity,
        domain: AllocationDomain,
    ) -> Result<Entity, EcsError> {
        world.entity_scope(|scope| {
            let owned = scope.try_acquire(target)?;
            let weak = crate::bundle_input::WeakArrayInput::<1, ()>::new([&owned])?;
            let strong = crate::bundle_input::StrongArrayInput::<1, ()>::new([owned])
                .map_err(|rejected| rejected.error)?;
            let input = (strong, weak, crate::bundle_input::EmptyQueue::<()>::new());
            let created = scope.insert(domain, input)?;
            let entity = created.entity();
            drop(created);
            Ok(entity)
        })
    }
    // 拥有引用 Drop 不借住组件存储；验证其与活组件短借用的签名组合。
    fn release_while_component_borrowed<C: Component>(
        world: &mut World,
        entity: Entity,
    ) -> Result<(), EcsError> {
        world.entity_scope(|scope| {
            let owned = scope.try_acquire(entity)?;
            let component = scope.get_mut::<C>(entity)?;
            drop(owned);
            drop(component);
            Ok(())
        })
    }
}

impl<'s> EntityScope<'s> {
    /// # 用途
    /// 将 request 中的存活实体移到目标分区；不移动物理行，也不改变 tick 或通知。
    /// 无有效强引用或目标超界时拒绝，同区请求验证后不修改。
    pub fn move_partition(
        &mut self,
        request: crate::partition::PartitionMove,
    ) -> Result<(), EcsError> {
        self.move_partition_inner(request)
    }

    /// # 用途
    /// 交还一份由 OwnedEntity::forget 转出的强引用；返回是否已登记待销毁。
    /// # Safety
    /// entity 属于当前 World，调用方拥有一份未释放的强引用责任；每份只能交还一次。
    pub unsafe fn delete(&mut self, entity: Entity) -> Result<bool, EcsError> {
        self.delete_inner(entity)
    }
    /// # 用途
    /// 为本 World 的存活 entity 增加一份 strong，不授予组件权限。
    /// 失效/归零/溢出拒绝且计数不变；结果绑定 's，不借住本次 self，不标 Changed。
    pub fn try_acquire(&self, entity: Entity) -> Result<OwnedEntity<'s>, EcsError> {
        self.try_acquire_inner(entity)
    }
    /// # 用途
    /// 读取 entity 的 C；未知类型/失效实体/缺组件返回 Ok(None)，存在返回 Ok(Some)，不隐式登记。
    /// 停止或会话失效返回 Err，在任何数据访问前拒绝，不以 None 掩盖停止。
    /// 组件借用绑定 'a；内置访问转出的拥有引用绑定 's，无裸内置头替换能力。
    pub fn get<'a, C: Component>(
        &'a self,
        entity: Entity,
    ) -> Result<Option<ComponentRead<'a, 's, C>>, EcsError> {
        self.get_inner::<C>(entity)
    }
    /// # 用途
    /// 独占访问 entity 的 C；未知类型/失效实体/缺组件返回 Ok(None)，存在返回 Ok(Some)，不隐式登记。
    /// 停止或会话失效返回 Err，在身份定位/时钟分配/取值前拒绝，不改变组件和计数。
    /// 结果短借用阻止冲突操作，容器 pop 可转出 's 的拥有责任；写入按需求分配/复用操作 tick。
    /// 内置类型返回专用访问对象，不允许整体替换头。时间耗尽或 Changed 发布失败标停并 panic。
    pub fn get_mut<'a, C: Component>(
        &'a mut self,
        entity: Entity,
    ) -> Result<Option<ComponentWrite<'a, 's, C>>, EcsError> {
        self.get_mut_inner::<C>(entity)
    }
    /// # 用途
    /// 按 Q 一次获取 entity 的组合数据；拒绝冲突写借用、无实体、缺必需组件或活 tick 观察。
    /// 只绑定当前原型；结果短借 self，组件值和身份责任不能越过各自寿命。不修改结构。
    pub fn query<'a, Q: crate::query::QueryData>(
        &'a mut self,
        entity: Entity,
    ) -> Result<Q::Item<'a, 'a>, EcsError> {
        self.query_inner::<Q>(entity)
    }
    /// # 用途
    /// 用已登记的 state 在当前作用域绑定可重复点查或遍历的查询。
    /// 只接受无需观察窗口的查询；绑定结果独占短借用 scope 和 state。
    pub fn bind_query<'a, Q: crate::query::QueryData, F: crate::query::QueryFilter>(
        &'a mut self,
        state: &'a mut crate::query::QueryState<Q, F>,
    ) -> Result<crate::query::Query<'a, Q, F>, EcsError> {
        self.bind_query_inner(state, None)
    }
    /// # 用途
    /// 绑定有变化观察的查询；last_run 是同源上次观察进度，None 表示首次。
    /// 上界使用本次绑定的写 tick；错误不推进调用者的观察进度。
    pub fn bind_query_since<'a, Q: crate::query::QueryData, F: crate::query::QueryFilter>(
        &'a mut self,
        state: &'a mut crate::query::QueryState<Q, F>,
        last_run: Option<crate::change_detection::ChangeTick>,
    ) -> Result<crate::query::Query<'a, Q, F>, EcsError> {
        self.bind_query_inner(state, Some(last_run))
    }

    /// # 用途
    /// 绑定只读查询，不推进写 tick。state 必须属于当前 World，且查询无需观察窗口。
    pub fn bind_read_query<'a, Q: crate::query::ReadOnlyQueryData, F: crate::query::QueryFilter>(
        &'a mut self,
        state: &'a mut crate::query::QueryState<Q, F>,
    ) -> Result<crate::query::Query<'a, Q, F>, EcsError> {
        self.bind_read_query_inner(state, None)
    }

    /// # 用途
    /// 绑定只读查询，使用调用者提供的同源 window，顺序非法时报错，不推进时钟。
    pub fn bind_read_query_with_window<
        'a,
        Q: crate::query::ReadOnlyQueryData,
        F: crate::query::QueryFilter,
    >(
        &'a mut self,
        state: &'a mut crate::query::QueryState<Q, F>,
        window: crate::change_detection::ChangeWindow,
    ) -> Result<crate::query::Query<'a, Q, F>, EcsError> {
        self.bind_read_query_inner(state, Some(window))
    }
    /// # 用途
    /// 绑定预定增删集合的 state；转换结果立即发布，整次绑定共用写 tick。
    /// 句柄独占短借用 scope 和 state，释放后可执行其他实体操作。
    pub fn bind_alter<'a>(
        &'a mut self,
        state: &'a mut crate::alter::AlterState,
    ) -> Result<crate::alter::Alter<'a>, EcsError> {
        self.bind_alter_inner(state)
    }
    /// # 用途
    /// 以 domain 同时作为出生和初始当前分区，从 values 推导原型并自动登记缺少的组合。
    /// domain 必须有效，values 所有类型和 Table 已登记且 World 已冻结；返回初始 strong=1。
    /// 校验错误释放未安装输入。首次创建修改后不可恢复失败标停；行已发布后的通知失败不回滚。
    /// 结果绑定 's，不借住 self；输入中的强/弱责任只安装一次。
    /// 内置安装及未发布清理遵守 bundle::Bundle 的责任协议；通过 BundleWriter 的封闭内置写通道直接安装。
    pub fn insert<B: crate::bundle::Bundle>(
        &mut self,
        domain: AllocationDomain,
        values: B,
    ) -> Result<OwnedEntity<'s>, EcsError> {
        self.insert_inner(domain, values)
    }
    /// # 用途
    /// 按同源 plan 创建实体；values 必须与已解析 Bundle 的有序形状一致，domain 指定出生域。
    /// 返回绑定整个作用域的拥有引用；错误不发布实体。
    pub fn insert_with<B, I>(
        &mut self,
        plan: &crate::insert::InsertPlan<B>,
        domain: AllocationDomain,
        values: I,
    ) -> Result<OwnedEntity<'s>, EcsError>
    where
        B: crate::bundle::SystemBundle<Shape = B> + 'static,
        I: crate::bundle::SystemBundle<Shape = B>,
    {
        self.insert_with_inner(plan, domain, values)
    }

    /// # 用途
    /// entity 为存活完整键；added 是源中不存在的已登记新增值，removed 为源中存在的无重复编号。
    /// 增删不相交，空增删不修改；自动推导/登记目标，不改变实体当前分区。
    /// 输入校验错误不改实体，首次修改后失败 panic；保留共有值及其 tick，发布目标位置并记录增删通知。
    /// 调用前所有冲突组件借用必须结束，但可保留本作用域 OwnedEntity。
    /// 新增内置值安装遵守 bundle::Bundle，已安装部分与剩余输入不能重复释放。
    pub fn change_archetype<B: crate::bundle::Bundle>(
        &mut self,
        entity: Entity,
        added: B,
        removed: &[ComponentId],
    ) -> Result<(), EcsError> {
        self.change_archetype_inner(entity, added, removed)
    }
}
