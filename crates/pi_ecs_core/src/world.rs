//! World ownership, host access and runtime authorization.
//! 参数层仍凭运行授权受控 unsafe 取值；宿主 WorldPin/WorldWrite 在 下是普通安全借用。
#[path = "world_inner.rs"]
mod world_inner;

#[cfg(test)]
mod shared_maintenance_compile_checks {
    use crate::{
        alter::AlterState, component::ComponentId, entity_container::EntityQueueMut, world::World,
    };
    use pi_ecs_types::{entity::Entity, error::EcsError};
    // 仅编译函数体，不作为运行测试调用失败桩；验证签名组合，不证明内部授权安全。
    fn host_resources<T: Send + Sync + 'static>(world: &mut World) -> Result<(), EcsError> {
        {
            let pin = world.pin()?;
            let value = pin.resource::<T>();
            let items = pin.multi_resource::<T>();
            drop((value, items));
        }
        {
            let mut access = world.write()?;
            let value = access.resource_mut::<T>();
            drop(value);
        }
        let removed = world.remove_resource::<T>()?;
        drop(removed);
        Ok(())
    }
    fn pin_read<C: crate::component::Component>(
        world: &mut World,
        entity: Entity,
    ) -> Result<(), EcsError> {
        let pin = world.pin()?;
        {
            let value = pin.get::<C>(entity);
            drop(value);
        }
        drop(pin);
        world.read_scope(|pin| {
            let value = pin.get::<C>(entity);
            drop(value);
        })?;
        world.flush_destruction()
    }
    fn pin_owned<'w>(
        world: &'w mut World,
        owner: Entity,
    ) -> Result<Option<crate::owned_entity::OwnedEntity<'w>>, EcsError> {
        world.read_scope(|pin| {
            let Some(queue) = pin.get::<crate::entity_container::EntityQueue<()>>(owner) else {
                return Ok(None);
            };
            queue.front_owned()
        })?
    }
}

use std::sync::atomic::{AtomicUsize, Ordering};

use crate::{
    archetype::Archetype,
    component::{ComponentId, ComponentInfo, StoragePolicy},
    registry::TypeRegistry,
};
use pi_ecs_storage::table::TableLayout;
use pi_ecs_types::{
    entity::ArchetypeId,
    entity::{Entity, EntityLocation},
    error::EcsError,
};
/// Host and scheduler hold an exclusive World borrow.
/// 函数体内需要共享读时写 &*world，两种模式都成立；参数层仍可凭运行授权受控 unsafe 取值。
pub type WorldRef<'a> = &'a mut World;
pub use world_inner::reborrow_world;
/// 宿主访问门禁模式；转换由 Stage 和宿主入口驱动，World 只保存当前值。
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum AccessMode {
    /// 无授权：可进入多个只读 pin，或由 Stage 进入 Running/Maintaining。
    Idle,
    /// 宿主只读 pin 计数；计数为零回到 Idle。
    Pinning(usize),
    /// 系统运行中；排斥宿主 pin/write 与其他维护。
    Running,
    /// 结构维护中；排斥 pin/write 与系统运行。
    Maintaining,
    /// 不可恢复失败；不再进入任何运行/写/维护或组件读授权态。
    /// 仅允许不读取实体组件内容的只读诊断元数据；引用释放/关闭清理可继续，不能复活。
    Stopped,
}
/// Shared runtime gate. The root host loan remains exclusive.
pub(crate) struct AccessState {
    /// # 用途
    /// 共享门禁的原子状态；仅在对应访问协议下转换。
    pub(crate) mode: AtomicAccessMode,
}

/// # 用途
/// 原子保存访问模式与只读 pin 计数。
pub(crate) struct AtomicAccessMode(AtomicUsize);
impl AtomicAccessMode {
    /// # 用途
    /// 按给定模式初始化门禁。
    pub(crate) const fn new(mode: AccessMode) -> Self {
        Self(AtomicUsize::new(Self::encode(mode)))
    }
    /// # 用途
    /// 把访问模式编码为单个原子整数。
    const fn encode(mode: AccessMode) -> usize {
        match mode {
            AccessMode::Idle => 0,
            AccessMode::Running => 1,
            AccessMode::Maintaining => 2,
            AccessMode::Stopped => 3,
            AccessMode::Pinning(count) => {
                assert!(count <= usize::MAX - 4);
                count + 4
            }
        }
    }
    /// # 用途
    /// 把原子整数解码为访问模式和 pin 计数。
    fn decode(bits: usize) -> AccessMode {
        match bits {
            0 => AccessMode::Idle,
            1 => AccessMode::Running,
            2 => AccessMode::Maintaining,
            3 => AccessMode::Stopped,
            n => AccessMode::Pinning(n - 4),
        }
    }
    /// # 用途
    /// 以 Acquire 顺序读取当前模式。
    pub(crate) fn get(&self) -> AccessMode {
        Self::decode(self.0.load(Ordering::Acquire))
    }
    /// # 用途
    /// 设置门禁模式；一旦停止，普通设置不能恢复运行。
    pub(crate) fn set(&self, next: AccessMode) {
        if next == AccessMode::Stopped {
            self.0.store(3, Ordering::Release);
        } else {
            let _ = self
                .0
                .fetch_update(Ordering::AcqRel, Ordering::Acquire, |old| {
                    (old != 3).then(|| Self::encode(next))
                });
        }
    }
    /// # 用途
    /// 仅当当前模式等于期待值时尝试原子转换。
    pub(crate) fn transition(&self, from: AccessMode, to: AccessMode) -> bool {
        self.0
            .compare_exchange(
                Self::encode(from),
                Self::encode(to),
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_ok()
    }

    #[cfg(test)]
    pub(crate) fn set_for_test(&self, mode: AccessMode) {
        self.0.store(Self::encode(mode), Ordering::Release);
    }
}
impl AccessState {
    /// # 用途
    /// 创建尚未授予任何访问的门禁。
    pub(crate) const fn new() -> Self {
        Self {
            mode: AtomicAccessMode::new(AccessMode::Idle),
        }
    }
    /// # 用途
    /// 检查共享门禁是否进入停止态。
    pub(crate) fn is_stopped(&self) -> bool {
        self.mode.get() == AccessMode::Stopped
    }
    /// # 用途
    /// 把共享门禁标记为停止。
    pub(crate) fn stop(&self) {
        self.mode.set(AccessMode::Stopped);
    }
}

/// 长期登记的来源凭证；World 移动后仍有效，不暴露可构造的数值。
#[derive(Clone, Copy, Eq, PartialEq)]
pub struct WorldBinding(u64);

impl std::fmt::Debug for WorldBinding {
    /// # 用途
    /// 格式化来源凭证；调试构建显示数值，发布构建隐藏。
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        #[cfg(debug_assertions)]
        return f.debug_tuple("WorldBinding").field(&self.0).finish();
        #[cfg(not(debug_assertions))]
        f.write_str("WorldBinding")
    }
}

impl WorldBinding {
    #[cfg(debug_assertions)]
    /// # 用途
    /// 读取仅用于调试的 World 来源编号。
    pub(crate) fn debug_id(self) -> u64 {
        self.0
    }
}

/// 支持分区的非泛型 World；游戏与渲染使用不同实例；持有核心固定身份实现和分区状态。
/// 组件/Table/原型/通知全局共享；实体按出生分区分配，当前分区只存于位置用于分类系统过滤。
pub struct World {
    /// 全 World 长期查询的 tick 需求登记，通知需求由 notifications.subscriptions 单源提供。
    pub(crate) tracking: crate::tracking::TrackingRegistry,
    /// 整体关闭的单向状态；独占访问，不与 AccessState 的运行/停止门禁混为一谈。
    pub(crate) shutdown: crate::shutdown::ShutdownState,
    /// 长期登记和缓存的不可伪造来源凭证。
    pub(crate) binding: WorldBinding,
    /// 唯一身份定位入口；同步槽表中统一保存位置与强弱计数。
    /// 位置按单槽一致读取；强弱计数原子更新，回收需要维护阶段独占。
    pub(crate) entities: crate::entity_store::EntityStore,
    /// 统一类型化命令服务，payload 原地延迟可见，外部入口不提供组件权限。
    pub(crate) commands: pi_ecs_command::command::CommandHub,
    /// 全 World 唯一资源实例。
    pub(crate) resources: crate::resource::ResourceStore,
    /// 每 World 的查询默认来源，独占维护修改，查询仅共享读取。
    pub(crate) query_defaults: crate::query_data::QueryDefaults,
    /// 生产者多例紧凑数组；结构变动更新 core 映射/版本，各参数在下次 prepare 惰性刷新偏移。
    pub(crate) multi_resources: crate::resource::MultiResourceStore,
    /// 强引用归零只登记；阶段末无组件借用时收束物理销毁。
    pub(crate) pending_destruction: crate::destruction::PendingDestruction,
    /// 按完整容器组件类型隔离的节点池目录，注册冻结后只读。
    pub(crate) entity_nodes: crate::entity_container::NodePoolDirectory,
    /// 构造后固定的分区数，默认1；上限为 MAX_PARTITIONS，当前分区编号须小于该值。
    pub(crate) partition_count: usize,
    /// Host-owned nonzero change clock; workers receive ticks before dispatch.
    pub(crate) change_tick: crate::change_detection::ChangeTick,
    /// # 用途
    /// 上次完成 tick 维护时的时钟值。
    pub(crate) last_tick_maintenance: crate::change_detection::ChangeTick,
    /// # 用途
    /// tick 维护代次，供长期读取状态判断是否需要同步。
    pub(crate) tick_maintenance_epoch: u64,
    /// Added/Changed/Removed 的可靠多读者通知及历史旧值所有权。
    pub(crate) notifications: crate::notification::Notifications,
    /// 本 World 恢复后递增，所有布局相关派生计划须失效重建。
    pub(crate) layout_epoch: u64,
    /// 本 World 独占的类型、Table 布局及动态原型登记；不与另一 World 共用可变登记状态。
    pub(crate) registry: TypeRegistry,
    /// 冻结前为 None；全局 Table/独立存储/原型成员准备成功后一次安装。
    pub(crate) storage: Option<pi_ecs_storage::storage::WorldStorage>,
    // 单一内部门禁：Idle 可进入多个宿主只读 pin 或 Running/Maintaining 排他态。
    // pin 存活时拒绝运行、组件写与维护；全部读授权释放后才可转入冲突状态。
    // 子 Schedule 复用根运行授权；完成任务/借用/提交收束后才回 Idle，不可恢复失败进停止态。
    // 宿主运行后使用具体资源/flush/compact_storage/恢复入口，不返回整个 &mut World，也不共享转可变。
    // 停止态传播：entity_scope/write/pin/query/try_acquire/insert/change_archetype、
    // 资源/默认值修改、通知订阅/回收、原型登记、flush/compact_storage/迁区以及阶段运行均不得重新进入。
    // 各自 Result 入口须在数据访问与时钟分配前返回错误；停止不解释为缺组件/空集合。
    // 允许只读诊断元数据、拥有责任释放和整体关闭清理；禁止新增强/弱责任或重置停止状态。
    // EntityScope 与 WorldWrite 的组件访问先检查本次授权；本地通知失败不能被闭包捕获后解除。
    // World 只保存 AccessState；模式转换、等待与失败停机的驱动在 Stage 和宿主入口。
    /// # 用途
    /// 共享授权门禁及停止状态；不授予业务值访问，转换受宿主或根运行协议约束。
    pub(crate) access: AccessState,
}
// 依赖 storage 的 RowCell、IndependentArray/RawArr 自身 Sync 不变量；运行期协议仍待实现验证。
const _: fn() = || {
    fn assert_sync<T: Sync>() {}
    assert_sync::<World>();
};
/// 独占维护的内部退出保护；只借门禁，不借业务字段。
pub(crate) struct MaintenanceGuard<'a> {
    /// # 用途
    /// 退出时要结算的共享访问门禁。
    pub(crate) access: &'a AccessState,
    /// # 用途
    /// 标记受保护操作是否正常完成。
    pub(crate) completed: bool,
    /// # 用途
    /// 标记退出前是否处于运行阶段。
    pub(crate) running: bool,
}
impl MaintenanceGuard<'_> {
    /// # 用途
    /// 标记操作正常完成，供退出保护归还授权。
    pub(crate) fn complete(&mut self) {
        self.completed = true;
    }
}
impl Drop for MaintenanceGuard<'_> {
    /// # 用途
    /// 结束维护授权；根据完成状态执行对应退出路径。
    fn drop(&mut self) {
        self.drop_inner()
    }
}
/// 宿主只读访问授权，不是 std::pin::Pin，也不增加实体强计数；无 Copy/Clone/提前解锁接口。
/// 可并存多个只读 pin；首版排斥系统运行、组件写、结构修改/销毁/compact_storage/恢复。
/// Drop 归还一份授权；forget 只泄漏授权使冲突操作持续拒绝，不得失去旧借用保护。
pub struct WorldPin<'w> {
    /// World 保活借用，不向调用者暴露未经授权的组件入口；Drop 经 AccessState 归还读计数。
    pub(crate) world: &'w World,
}
impl<'w> WorldPin<'w> {
    /// entity 须为本 World 完整键；未知类型/无效实体/缺组件返回 None，不隐式登记。
    /// 普通值返回共享引用、内置类型返回只读对象，均借用 self，禁止越过 pin 解锁期。
    /// 裸读取不增持；成员 *_owned 所得寿命绑定 World，可在 pin 释放后存在，不携带读权限。
    pub fn get<C: crate::component::Component>(
        &self,
        entity: Entity,
    ) -> Option<crate::component::ComponentRead<'_, 'w, C>> {
        Self::pin_get_inner::<C>(self, entity)
    }
}
impl Drop for WorldPin<'_> {
    /// 释放读授权而不销毁业务值；panic 展开也须执行，不启动隐式维护。
    fn drop(&mut self) {
        Self::drop_pin_inner(self)
    }
}
/// 宿主独占资源写入，不是整个可变 World；不开放结构维护，无 Copy/Clone/提前解锁。
/// 与 pin、运行、其他写访问和维护互斥，Drop 释放，forget 只泄漏授权使冲突持续拒绝。
pub struct WorldWrite<'w> {
    /// 持有从 &mut World 取得的独占借用；普通安全代码直接写，不靠内部可变性。
    pub(crate) world: &'w mut World,
    /// 成功取得写授权后分配的非零时间，全部组件/资源/容器标记共用，不在每项写入时重新分配。
    pub(crate) tick: crate::change_detection::ChangeTick,
}
impl Drop for WorldWrite<'_> {
    /// 仅释放独占授权，不分配 tick、不延迟标记/发布、不隐式维护；展开亦需释放，致命失败不能解除停止态。
    fn drop(&mut self) {
        Self::drop_write_inner(self)
    }
}
impl World {
    /// # 用途
    /// 从同源 cell 的 entity 和当前 location 读取 C；组件缺失返回 None，不分配 tick。
    /// 组件结果借用 'a；身份责任能力仍绑定原来源 'w。
    /// # Safety
    /// 调用者保证位置已发布且有效，整个 'a 无冲突写入或结构修改。
    pub(crate) unsafe fn read_component_at<'a, 'w: 'a, C: crate::component::Component>(
        cell: crate::unsafe_world_cell::UnsafeWorldCell<'w>,
        entity: Entity,
        location: EntityLocation,
    ) -> Option<crate::component::ComponentRead<'a, 'w, C>> {
        unsafe { Self::read_component_at_inner::<C>(cell, entity, location) }
    }

    /// # 用途
    /// 无活值视图且持有独占宿主授权时推进一次变化时钟。
    /// # Safety
    /// cell 必须是同源独占来源，维护可重借组件和资源的 tick。
    pub(crate) unsafe fn advance_scope_tick(
        cell: crate::unsafe_world_cell::UnsafeWorldCell<'_>,
    ) -> crate::change_detection::ChangeTick {
        unsafe { Self::advance_scope_tick_inner(cell) }
    }

    /// # 用途
    /// 为作用域内 entity 的 C 绑定独占短结果；缺组件不分配 tick，命中分配一次。
    /// cell 和 location 必须同源；结果保留 'w 的身份责任能力。
    /// # Safety
    /// 调用者持 Maintaining，保证 location 当前有效且整个 'a 无冲突槽或结构访问。
    pub(crate) unsafe fn scope_write_component_at<'a, 'w: 'a, C: crate::component::Component>(
        cell: crate::unsafe_world_cell::UnsafeWorldCell<'w>,
        entity: Entity,
        location: EntityLocation,
    ) -> Option<crate::component::ComponentWrite<'a, 'w, C>> {
        unsafe { Self::scope_write_component_at_inner::<C>(cell, entity, location) }
    }

    /// # 用途
    /// 统一创建安装主体；host/scope 由 Maintaining 提供授权，系统由 Running 提供授权。
    /// cell 来自同源独占根；domain 是出生域；authorized/system_tick 是系统的有序声明和本轮时钟，宿主传 None。
    /// values 按 Bundle 协议直写，普通拒绝不发布实体；成功保持调用方持有的门禁模式。
    /// 行与身份移交后，通知发布失败在展开中标停；已发布值留给关闭清理。
    /// # Safety
    /// 调用者持匹配模式的结构权限，无冲突值、节点或布局借用；系统已验证有序声明。
    pub(crate) unsafe fn install_insert<'w, B: crate::bundle::Bundle>(
        cell: crate::unsafe_world_cell::UnsafeWorldCell<'w>,
        domain: pi_ecs_types::entity::AllocationDomain,
        authorized: Option<&[ComponentId]>,
        system_tick: Option<crate::change_detection::ChangeTick>,
        values: B,
    ) -> Result<crate::owned_entity::OwnedEntity<'w>, EcsError> {
        unsafe { Self::install_insert_inner(cell, domain, authorized, system_tick, values) }
    }

    /// # 用途
    /// 使用已经验证的同源计划执行宿主创建；域和值仍逐次校验。
    /// # Safety
    /// cell 来自独占 EntityScope，计划与当前 World 及布局代次相符。
    pub(crate) unsafe fn install_prepared_insert<'w, B, I>(
        cell: crate::unsafe_world_cell::UnsafeWorldCell<'w>,
        plan: &crate::insert::InsertPlan<B>,
        domain: pi_ecs_types::entity::AllocationDomain,
        values: I,
    ) -> Result<crate::owned_entity::OwnedEntity<'w>, EcsError>
    where
        B: crate::bundle::SystemBundle<Shape = B> + 'static,
        I: crate::bundle::SystemBundle<Shape = B>,
    {
        unsafe { Self::install_prepared_insert_inner(cell, plan, domain, values) }
    }

    /// # 用途
    /// 对 entity 严格增删组件：values 是新增 Bundle，removed 是待移除编号，均先校验。
    /// 空操作不分配 tick；成功发布一次修改，普通错误保留源实体与原门禁。
    /// # Safety
    /// cell 来自独占根，调用者已通过 Idle 或持有 Maintaining 结构授权，无冲突业务借用。
    pub(crate) unsafe fn change_archetype_in_cell<B: crate::bundle::Bundle>(
        cell: crate::unsafe_world_cell::UnsafeWorldCell<'_>,
        entity: Entity,
        values: B,
        removed: &[ComponentId],
    ) -> Result<(), EcsError> {
        unsafe { Self::change_archetype_in_cell_inner(cell, entity, values, removed) }
    }

    /// # 用途
    /// 分配进程内非零且永不复用的身份；全局 checked 分配，耗尽后永久返回 ResourceExhausted。
    /// 不允许计数回绕恢复可用，不消耗失败后再次分配历史编号；并发构造须保持唯一性。
    pub(crate) fn allocate_identity() -> Result<WorldBinding, EcsError> {
        Self::allocate_identity_inner()
    }
    /// # 用途
    /// 在独占实体操作作用域中运行 run；返回 R 不得携带本作用域拥有引用或组件借用。
    /// run 可跨操作保存 OwnedEntity，但组件借用须在下一次冲突操作前结束。
    /// 普通入口错误不调用 run；闭包错误原样返回，已完成操作不回滚；panic 不得捕获后继续使用 World。
    /// 正常/展开退出释放局部拥有责任和授权；不自动 flush_destruction、compact_storage 或推进模拟时间。
    /// 仅在 Idle、registry 已冻结且 storage 已安装时执行 run；拒绝不取 tick、不修改状态。
    /// 入口从宿主独占根派生同源能力，进入 Maintaining 并由私有维护守卫 管理退出。
    /// run 返回 Ok/普通 Err 后结束字段借用并归还会话；已停止的状态不得因正常返回恢复 Idle。
    /// panic 展开由外层会话置 Stopped；局部引用只交还责任，不隐式物理销毁，不吞掉 panic。
    /// EntityScope 本身不持有门禁 guard，forget 访问对象不能跳过外层退出保护。
    /// 首次创建修改后的失败须先停止再 panic；闭包内捕获不能允许后续操作或恢复 Idle。
    /// 写/维护入口均须遵守停止态拒绝及内部先停止后 panic；实际接线仍为配对芯实现责任。
    pub fn entity_scope<R>(
        &mut self,
        run: impl for<'s> FnOnce(&mut crate::entity_scope::EntityScope<'s>) -> Result<R, EcsError>,
    ) -> Result<R, EcsError> {
        /* 设计已确认：
        只读检查冻结/存储/Idle，失败不执行 run、不分配 tick。
        建立外层 维护守卫并进入 Maintaining；门禁字段与业务字段分开借用。
        用同源受限能力建立高阶寿命 EntityScope，执行 run；组件短借用不得外逃，拥有责任只在会话内。
        返回 Ok/普通 Err：结束 EntityScope 字段借用，完成会话；保持已停止状态，否则返回 Idle。
        panic 展开：局部拥有责任正常释放，外层会话 Drop 置 Stopped，继续展开，不回滚。
        即使闭包内部捕获了操作 panic，停止标记仍有效；后续读写操作拒绝，退出不得复活。
        不自动销毁/整理/登记原型或分配 tick，操作各自负责既定发布，非事务。
        */
        Self::entity_scope_inner(self, run)
    }
    /// 共享读取当前已分配的非零变化时钟，不递增、不代表并发写入已完成，不是快照/内存完成屏障。
    /// 宿主在相关写者收束后取观察上界；恢复后进度沿用已安装时钟，旧分支游标须另校验。
    pub fn read_change_tick(&self) -> crate::change_detection::ChangeTick {
        Self::read_change_tick_inner(self)
    }
    /// # 用途
    /// 静态独占不替代状态检查：仅 Idle/未关闭且无遗留授权时取得写授权。
    /// Running/Pinning/Maintaining/Stopped/关闭均在数据访问和分配 tick 前拒绝。
    /// 成功后分配一次非零 tick，回绕跳过零。
    /// 之后资源写包装共用该 tick，实际标记才产生变化；展开由原守卫标停，不能恢复运行。
    pub fn write(&mut self) -> Result<WorldWrite<'_>, EcsError> {
        Self::write_inner(self)
    }
    /// 取得授权后分配一次非零 ChangeTick，回绕跳过零。
    /// 成功但未修改值可消耗 tick，不产生值变化或通知；资源写包装共用该 tick。
    /// # 用途
    /// 完整复用 World::write 的状态检查与一次 tick 分配；前置拒绝不调用 run。
    /// run 仅短借写对象，R 不得含本次组件引用；正常结束释放授权，panic 标停并原样传播。
    /// Changed 发布失败局部标停，闭包内捕获 panic 后仍拒绝组件与资源访问，退出不恢复 Idle。
    /// 已发布写入不回滚，不补 finish，不自动 flush/compact_storage。
    pub fn write_scope<'w, R>(
        &'w mut self,
        run: impl for<'a> FnOnce(&'a mut WorldWrite<'w>) -> R,
    ) -> Result<R, EcsError> {
        Self::write_scope_inner(self, run)
    }
    /// R 可含 World 寿命的 OwnedEntity，不得含本次组件借用。
    /// 拒绝不调用 run，正常/展开释放授权，闭包中结构维护冲突须报错。
    /// 取得唯一只读授权：&mut World 被重借为 &World，pin 期间不能再取得 &mut。
    pub fn pin(&mut self) -> Result<WorldPin<'_>, EcsError> {
        Self::pin_inner(self)
    }
    /// 所有冲突入口须检查同一读授权状态；计数增持/释放仍允许但归零只登记，不物理销毁。
    /// 作用域：独占借用期间执行，闭包结束自动归还。
    pub fn read_scope<'w, R>(
        &'w mut self,
        run: impl for<'a> FnOnce(&'a WorldPin<'w>) -> R,
    ) -> Result<R, EcsError> {
        Self::read_scope_inner(self, run)
    }
    /// 申请拒绝不执行闭包，闭包 panic 展开释放授权；闭包内冲突维护应拒绝，不能提前解锁。
    // 宿主共享单组件读取迁入 WorldPin::get，不保留脱离读授权的 World::get。
    // 宿主实体写入位于 EntityScope，禁止脱离独占组件授权取得写结果。
    /// # 用途
    /// 为当前冻结 World 创建可复用的严格增删状态；added 和 removed 是本 World 的组件编号。
    pub fn alter_state(
        &self,
        added: &[ComponentId],
        removed: &[ComponentId],
    ) -> Result<crate::alter::AlterState, EcsError> {
        crate::alter::AlterState::new(self, added, removed)
    }

    /// # 用途
    /// 为 B 解析并发布目标原型，返回可在同源 EntityScope 中反复使用的创建计划。
    /// 仅冻结的 Idle World 可创建计划；不创建实体或推进写 tick。
    pub fn insert_plan<B: crate::bundle::SystemBundle<Shape = B> + 'static>(
        &mut self,
    ) -> Result<crate::insert::InsertPlan<B>, EcsError> {
        Self::insert_plan_inner(self)
    }

    /// 创建无额外过滤的长期准备态；self 须完成登记，不持有组件引用或隐式注册类型。
    /// 查询组合冲突或未登记类型返回错误；本态只与所属兼容 World 使用。
    pub fn query_state<Q: crate::query::QueryData>(
        &mut self,
    ) -> Result<crate::query::QueryState<Q>, EcsError> {
        Self::query_state_inner::<Q>(self)
    }
    /// 创建带 F 过滤的长期准备态；要求与 query 相同，不产生实体结果快照。
    pub fn query_state_filtered<Q: crate::query::QueryData, F: crate::query::QueryFilter>(
        &mut self,
    ) -> Result<crate::query::QueryState<Q, F>, EcsError> {
        Self::query_state_filtered_inner::<Q, F>(self)
    }

    /// # 用途
    /// 在已有系统运行结构授权下创建实体；access 是本 Insert 位置的同源叶子，partition 为其固定分区。
    /// ordered_components 是该位置授权的有序完整清单；输入的 Shape 不构成安全证明。
    /// 逐项核对实际输入类型和来源，且只用授权清单计划目标与发布通知；前置拒绝不发布实体。
    /// 安装及发布顺序复用 EntityScope::insert：默认不创建新 Table，直接写空槽，再发布成员、位置和 Added/Changed。
    /// 出生域与初始位置取 partition 的同一编号，tick 使用系统 this_run；不重入 Idle 门禁、不分配新 tick。
    /// 成功返回初始 strong，同系统授权寿命；展开沿已有停止和责任清理规则。
    /// # Safety
    /// 调用者须持完整目标的排他结构写授权，排除会被表/独立存储值搬移失效的活视图。
    pub(crate) unsafe fn insert_from_system<'w, B: crate::bundle::Bundle>(
        access: &crate::access::RunAccess<'w>,
        partition: pi_ecs_types::entity::PartitionId,
        ordered_components: &[crate::component::ComponentId],
        tick: crate::change_detection::ChangeTick,
        values: B,
    ) -> Result<crate::owned_entity::OwnedEntity<'w>, EcsError> {
        Self::insert_from_system_inner(access, partition, ordered_components, tick, values)
    }

    /// # 用途
    /// 在初始化登记阶段显式登记 T 与 storage；不要求 Clone 或 Default。
    /// 同类型同策略返回原 ComponentId，冲突或冻结后登记错误且登记不变。
    /// T 显式实现 Component，框架从 T::Access 生成一致的分类/释放元数据；不构造业务值。
    /// 不提供 static 类型自动普通组件适配，实际独立存储初始化由冻结阶段协调。
    pub fn register_component<T: crate::component::Component>(
        &mut self,
        storage: StoragePolicy,
    ) -> Result<ComponentId, EcsError> {
        Self::register_component_inner::<T>(self, storage)
    }

    /// 登记 components 对应的 Table；覆盖数量相同时，首次成功登记者优先。
    /// 输入必须是本 World 已登记且非显式独立存储的无重复组件；顺序不影响规范布局。
    /// 相同集合复用首次编号且不改变顺序；非法集合或冻结后登记错误，现有登记不变。
    /// 每 World 一个零号空 Table，基础身份 variant=0，不声明恢复域。
    pub fn register_table(&mut self, components: &[ComponentId]) -> Result<ArchetypeId, EcsError> {
        Self::register_table_inner(self, components)
    }

    /// 完成类型和 Table 登记、同号基础原型及各分区存储初始化；冻结后不再新增类型或布局。
    /// 在系统参数初始化和实体创建之前调用；重复成功冻结无副作用。
    /// 校验或准备失败不冻结，不发布部分可运行状态。
    /// 顺序：若已安装存储则幂等返回；先按当前登记构建全部 Table/列/独立存储/原型成员，
    /// 再提交 registry.freeze（失败保持未冻结），最后一次性安装 storage。
    /// 构建失败丢弃局部存储、不修改 registry；提交后发布可运行状态，不回滚。
    /// 分配失败/panic 由分配器或展开直接终止，不暴露半 World。
    pub fn finish_registration(&mut self) -> Result<(), EcsError> {
        Self::finish_registration_inner(self)
    }
    /// # 用途
    /// 检查 World 是否开放、未冻结，且没有外部订阅、查询登记或活命令接收者；不改变所有权或状态。
    pub fn validate_building(&self) -> Result<(), EcsError> {
        self.validate_building_inner()
    }

    /// 冻结后显式声明完整 components 集合；复用相同集合，基础原型与 Table 同号。
    /// 动态原型仅追加声明，不新增 Table；选最大覆盖的子集 Table，同分选先登记者。
    /// 未登记或重复组件、未冻结或编号耗尽返回错误且不公开半声明；不创建实体。
    /// 内部顺序：registry.plan_archetype → storage.prepare_archetype → registry.commit；
    /// 普通错误在提交前返回；成功只增加原型数量，不推进布局替换代次，查询/Alter 增量扫描。
    /// 此公开宿主入口仅 Idle；Running 中新增原型只由已有排他结构操作的内部准备路径完成，不能重入宿主门禁。
    pub fn register_archetype(
        &mut self,
        components: &[ComponentId],
    ) -> Result<ArchetypeId, EcsError> {
        Self::register_archetype_inner(self, components)
    }

    /// 显式选择本 World 基础 Table；base 必须 variant=0 且 components 包含其全部组件。
    /// components 必须符合已有集合幂等规则；失败不登记半原型，不允许跨 World 使用编号。
    /// 与 register_archetype 共用内部 plan → storage prepare → commit 及 宿主 Idle 门禁；base 必须 variant=0。
    pub fn register_archetype_on(
        &mut self,
        base: ArchetypeId,
        components: &[ComponentId],
    ) -> Result<ArchetypeId, EcsError> {
        Self::register_archetype_on_inner(self, base, components)
    }
    /// 只读取得 id 的组件元信息，未知编号返回 None；不能用于绕过显式登记。
    pub fn component_info(&self, id: ComponentId) -> Option<&ComponentInfo> {
        Self::component_info_inner(self, id)
    }
    /// 共享只读通知管理器；订阅增删仍走专用入口。
    pub fn notifications(&self) -> &crate::notification::Notifications {
        &self.notifications
    }
    /// 宿主 Idle 静止点登记通知订阅；组件须已登记，Running/Stopped/关闭拒绝。
    /// 系统阶段初始化改走 ParameterRegistration::subscribe_notice，不复用本宿主入口放宽门禁。
    pub fn subscribe_notice(
        &mut self,
        component: ComponentId,
        kind: crate::notification::NoticeKind,
    ) -> Result<crate::notification::NoticeSubscription, EcsError> {
        self.subscribe_notice_inner(component, kind)
    }
    /// 宿主 Idle/Stopped 静止点注销通知订阅；不推进其他读者游标，Running/关闭拒绝。
    /// 系统失败清理/注销经 ParameterRegistration::unsubscribe_notice；关闭由其清偿作用域承担。
    pub fn unsubscribe_notice(
        &mut self,
        subscription: crate::notification::NoticeSubscription,
    ) -> Result<(), EcsError> {
        self.unsubscribe_notice_inner(subscription)
    }
    /// 只读取得公共 Table 布局，未知编号返回 None，不暴露分区数据。
    /// # 用途
    /// 返回全部冻结 Table 声明，按稳定 Table 编号排列；未冻结返回 InvalidState。
    /// 结果只借本次 self，不含物理存储；借用期间禁止布局/原型目录结构修改。
    pub fn table_layouts(&self) -> Result<&[TableLayout], EcsError> {
        self.table_layouts_inner()
    }
    /// # 用途
    /// 返回全部已发布完整原型声明，未冻结返回 InvalidState，不含逻辑待建目标。
    /// 供阶段闭包和外部查询准备读取，不访问实体成员，不分配或推进版本。
    pub fn archetypes(&self) -> Result<crate::archetype::ArchetypeIter<'_>, EcsError> {
        self.archetypes_inner()
    }
    /// 只读取得公共 Table 布局，未知编号返回 None，不暴露分区数据。
    pub fn table_layout(&self, id: ArchetypeId) -> Option<&TableLayout> {
        Self::table_layout_inner(self, id)
    }
    /// 只读取得原型声明，未知编号返回 None，不返回独立成员列表。
    pub fn archetype(&self, id: ArchetypeId) -> Option<&Archetype> {
        Self::archetype_inner(self, id)
    }
    /// 创建默认单分区 World；等价于 World::with_partitions::<1>()。
    /// 游戏和渲染分别构造独立 World，不执行系统；失败不发布部分实例。
    pub fn new() -> Result<Self, EcsError> {
        Self::with_partitions::<1>()
    }

    /// 创建分区数为 PARTITION_COUNT 的 World，数量构造后固定。
    /// 合法范围 1..=MAX_PARTITIONS(4096)；0 或超限在分配前返回错误。
    /// 出生分区与当前分区共用编号：AllocationDomain < MAX_DOMAINS，迁区不改出生分区。
    /// 首版 EntityCategory 恒为 0，不写入实体键。
    /// 返回相同的非泛型 World；非法数量或初始化失败返回错误，不发布部分实例。
    pub fn with_partitions<const PARTITION_COUNT: usize>() -> Result<Self, EcsError> {
        Self::with_partitions_inner::<PARTITION_COUNT>()
    }

    /// 校验完整身份后返回位置副本，不持有组件借用，不修改身份映射。
    ///
    /// # Arguments
    /// * `entity` - 完整键，包含代际和出生分区位。
    ///
    /// # Returns
    /// 无效键返回 None；有效键返回当前存储实例与行，状态不变。
    pub fn locate(&self, entity: Entity) -> Option<EntityLocation> {
        Self::locate_inner(self, entity)
    }

    /// 回收通知系统中已无读者借用且通过最小游标的 Removed 旧值；统一经 release_value 选择特殊释放。
    /// 调用者须处于无通知批次/旧值借用的收束点；普通 Added/Changed 头不在此释放。
    /// 仅宿主 Idle 进入 Maintaining，成功回 Idle，异常标停；不在 Running 内嵌套调用。
    /// 不分配业务 tick、不物理销毁归零实体/回收身份槽；新归零仅登记，宿主可随后 flush_destruction。
    /// 阶段末统一 flush 主体在已有 Running 授权内执行相同旧值释放协议，不重入此宿主门禁。
    pub fn reclaim_notifications(&mut self) -> Result<(), EcsError> {
        Self::reclaim_notifications_inner(self)
    }

    /// 在阶段末整理结构修改留下的待移除 Table 行，并修正换行影响的身份位置。
    /// self 必须处于无其他线程、查询、组件引用或存储视图访问的独占同步点。
    /// 整理本身不改变实体身份和逻辑组件集合，不伪造 Added/Removed/Changed。
    /// 成功后待整理行已处理，所有存活实体指向正确的当前分区、Table 和行。
    /// compact_storage 负责物理填洞及位置修复，不作为结构修改首次可见的发布点。
    /// 已移出或已析构的值不得再次析构；移除值的处理在对应修改提交路径完成。
    /// 按 ArchetypeId 升序处理；同 Table 用尾部存活行填前方洞，全部列共用动作表。
    /// 每次移动修复对应来源域的位置，之后按新长度合并 pi_arr 桶并重置认领/发布长度。
    /// 无待移除行时仍可合并扩展桶；重复调用不产生逻辑状态变化。
    /// Table 整理须同步修正原型成员的 table_row；原型成员填洞须修正 EntityLocation::archetype_row。
    /// IndependentStore 不参与阶段末整理；其 remove 只返回 OwningPtr，不搬动其他实体。
    /// 整理前准备动作表和所需空间；开始搬行后失败直接 panic，不回滚。
    /// 当前公开入口仅宿主 Idle 认领 Maintaining，正常返回回 Idle，搬行后展开保持 Stopped。
    /// 调度不得在 Running 内直接重入此宿主入口；需要运行内整理时另有显式设计后才提供能力。
    /// 不随每个 Stage 自动执行，避免隐式搬行。
    /// 委托 WorldStorage::compact，接收 CompactedLocation 后经身份表无分配修正全部位置；
    /// 应用时保留当前分区，交接完成前不可返回 Idle 或恢复业务读取，失败保持 Stopped。
    pub fn compact_storage(&mut self) -> Result<(), EcsError> {
        /* 设计已确认：沿用 pi_world 的阶段末整理，先准备动作表再执行。
        中文伪码：
          在独占同步点处理待移除行；不对纯迁区的共享独立存储值执行操作。
          按区号和 ArchetypeId 升序生成尾部存活行到前洞的动作表；全部列应用同表。
          更新行标记和各来源域的位置；无活值区截尾，按新长度合并 pi_arr 桶。
          清理待整理记录并重置认领/发布长度；中途失败直接 panic，不恢复或继续使用 World。
          整理原型成员并修正 archetype_row；不调用 IndependentStore 整理。
        */
        Self::compact_storage_inner(self)
    }
}

impl World {
    /// # 用途
    /// 返回刻度清扫代次，供调度器判断长时间未运行的游标是否已过期。
    pub fn tick_maintenance_epoch(&self) -> u64 {
        self.tick_maintenance_epoch
    }
}
