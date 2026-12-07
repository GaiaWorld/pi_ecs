//! SystemStage 是完整收束的动作节点，独占其 System 实例及运行状态。
//! 已确认不做跨 SystemStage System 实例共享；函数可复用，实例状态独立。
//! 当前由 Schedule 拥有并按登记顺序运行，SystemStage 自行计算冲突与顺序，再交绑定 Executor 执行。
#[path = "stage_inner.rs"]
mod stage_inner;
use crate::executor::{Executor, ExecutorId};
use crate::system::System;
/// 按值接管被拒绝；原对象及其清偿责任仍归调用者。
pub struct InstallError<T> {
    /// 拒绝诊断。
    pub error: EcsError,
    /// 未被接管的原值。
    pub value: T,
}
impl<T> std::fmt::Debug for InstallError<T> {
    /// # 用途
    /// 显示诊断，不要求原值实现 Debug。
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        Self::fmt_install_error(self, f)
    }
}
use pi_ecs_core::{
    access::ResolvedAccess,
    world::{World, WorldRef},
};
use pi_ecs_types::error::EcsError;
/// 所属 Schedule 内唯一的阶段标识。
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct StageId(
    /// 本调度局部编号。
    pub u32,
);

/// # 用途
/// 定义异构阶段的安装、执行与注销。一次进入须同步收束所有任务和参数。
pub trait Stage: std::any::Any {
    /// # 用途
    /// 检查阶段配置，不运行 System 或获取 World 参数。
    fn validate_configuration(&self) -> Result<(), EcsError>;
    /// # 用途
    /// 确认阶段的登记责任可由新 Schedule 接管。
    fn validate_install(&self) -> Result<(), EcsError>;
    /// # 用途
    /// 在父会话内执行一次阶段。
    fn run(&mut self, cx: &mut StageRun<'_>) -> Result<(), EcsError>;
    /// # 用途
    /// 在 World 静止时清偿阶段持有的登记责任。
    fn release_world(&mut self, cx: &mut StageTeardown<'_>) -> Result<(), EcsError>;
}

/// # 用途
/// 在 Schedule 的根运行授权下借出阶段所需能力；不能由外部构造。
pub struct StageRun<'a> {
    pub(crate) world: WorldRef<'a>,
    pub(crate) executor: Option<&'a mut Executor>,
}

impl StageRun<'_> {
    /// # 用途
    /// 在派发前登记本阶段拥有的 System 参数。
    pub fn register_parameters<R>(
        &mut self,
        f: impl FnOnce(&mut crate::system_param::ParamRegistration<'_>) -> Result<R, EcsError>,
    ) -> Result<R, EcsError> {
        self.world.parameter_registration_scope(|access| {
            f(&mut crate::system_param::ParamRegistration::new(access))
        })
    }

    /// # 用途
    /// 发布新登记的追踪需求，然后再开始派发。
    pub fn apply_tracking(&mut self) -> Result<(), EcsError> {
        self.world.apply_tracking()
    }

    /// # 用途
    /// 同步执行一个已初始化的 System，参数收束后交回拥有型输出。
    pub fn run_system(
        &mut self,
        system: &mut dyn System,
        input: crate::system::SystemInput<'_>,
    ) -> Result<Option<Box<dyn std::any::Any>>, EcsError> {
        crate::behavior::run_system(system, self.world, input)
    }
}

/// # 用途
/// 由 Schedule 在静止点发放的 World 清偿上下文。
pub struct StageTeardown<'a> {
    pub(crate) world: &'a mut World,
}

impl StageTeardown<'_> {
    /// # 用途
    /// 使用原 World 的参数注销作用域清偿本阶段的长期登记。
    pub fn unregister_parameters<R>(
        &mut self,
        f: impl FnOnce(&mut crate::system_param::ParamRegistration<'_>) -> Result<R, EcsError>,
    ) -> Result<R, EcsError> {
        self.world.parameter_unregistration_scope(|access| {
            f(&mut crate::system_param::ParamRegistration::new(access))
        })
    }
}

/// # 用途
/// 旧构造器的安装默认值；自定义阶段可直接使用 Schedule::install_stage。
pub trait StageRegistration: Stage {
    fn registration(&self) -> (StageId, Option<ExecutorId>);
}

impl StageRegistration for SystemStage {
    fn registration(&self) -> (StageId, Option<ExecutorId>) {
        (self.id, Some(self.executor))
    }
}

impl Stage for SystemStage {
    fn validate_configuration(&self) -> Result<(), EcsError> {
        SystemStage::validate_configuration(self)
    }
    fn validate_install(&self) -> Result<(), EcsError> {
        SystemStage::validate_install(self)
    }
    fn run(&mut self, cx: &mut StageRun<'_>) -> Result<(), EcsError> {
        if self.graph.is_some() {
            if let Some(flow) = &mut self.entry_flow {
                flow.run_stage_entry(cx.world)?;
            }
            return self.graph.as_mut().expect("graph mode selected").run(cx);
        }
        let executor = cx.executor.as_deref_mut().ok_or_else(|| {
            pi_ecs_types::error::classified_error(
                pi_ecs_types::error::ErrorKind::InvalidInput,
                "SystemStage requires an executor",
            )
        })?;
        SystemStage::run(self, &mut *cx.world, executor)
    }
    fn release_world(&mut self, cx: &mut StageTeardown<'_>) -> Result<(), EcsError> {
        SystemStage::unregister(self, cx.world)
    }
}
/// 安装拒绝时归还原图，已绑定的图仍可在原 World 上清偿。
pub struct StageFlowInstallError {
    /// 安装拒绝的原因。
    pub error: EcsError,
    /// 未被阶段接管的原图及登记责任。
    pub flow: crate::inter_frame::SystemFlow,
}
/// # 用途
/// 控制同一阶段内安全但有共享发布顺序的写者如何排序。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum StageWritePolicy {
    /// 同流发布者、触及同表的结构写及共享出生域的 Insert 按登记顺序；业务依赖优先。
    Ordered,
    /// 已证明兼容的写者可同波次规划。
    #[default]
    Concurrent,
}

/// 一组系统、先后依赖及访问关系；Schedule 顺序执行，阶段之间不重叠。
pub struct SystemStage {
    /// 所属调度内唯一标识。
    pub(crate) id: StageId,
    /// 运行本阶段的执行器；多个阶段允许复用同一编号。
    pub(crate) executor: ExecutorId,
    /// 本阶段共享写的排序策略。
    pub(crate) write_policy: StageWritePolicy,
    /// 系统槽按登记顺序排列；下标即执行计划中的系统序号，运行期不重排或移除。
    pub(crate) systems: Vec<StageSystem>,
    /// # 用途
    /// 自动登记从此候选向下找历史未用编号；None 表示已耗尽，拒绝时不推进。
    next_auto_system_id: Option<u64>,
    /// 本阶段专用数据流：每次进入先派发，不与其他阶段或帧间图匹配。
    pub(crate) entry_flow: Option<crate::inter_frame::SystemFlow>,
    /// # 用途
    /// 显式图模式；普通波次与图模式不混用系统登记槽。
    pub(crate) graph: Option<crate::behavior::GraphStage>,
    pub(crate) composition: crate::stage_compose::Composition,
    /// 排序缓存所属 (World 身份, 布局替换代次, 已发布原型总量)，与系统匹配扫描进度职责不同。
    /// 首次/登记变化/注销时 None；仅潜在权限展开及排序全部成功才更新，运行中不推进。
    pub(crate) ordering_snapshot: Option<(pi_ecs_core::world::WorldBinding, u64, usize)>,
    /// 对应 ordering_snapshot 的排序结果；覆盖本阶段 Alter 潜在目标闭包，阶段内固定。
    pub(crate) ordering: Option<crate::stage_plan::StagePlan>,
    // 顺序约束：同组件先写后读；多个写者按登记顺序，最终由 stage_plan 计算。
}
/// 单线程构建的系统对象：不要求 Send；Parallel 已在 Executor::new 拒绝。
pub(crate) type SystemObject = Box<dyn System>;
/// 可登记到 SystemStage 的系统的编译期门槛，随构建模式统一，不由调用者逐系统选择。
/// 单线程构建不附加 Send；并行与否由阶段准备的计划决定。
pub trait StageSystemBound: System {}
impl<T: System> StageSystemBound for T {}

/// # 用途
/// 普通阶段可接管的输入。M 区分实例、默认配置函数及已配置构建器，由编译器推导。
pub trait StageSystemSource<M>: system_source::Sealed<M> {}

impl<S: system_source::Sealed<M>, M> StageSystemSource<M> for S {}

/// # 用途
/// 携带既有 SystemId 的系统实例登记标记；调用侧自动推导。
#[doc(hidden)]
pub struct ExistingSystem;

/// # 用途
/// 使用默认配置的函数登记标记；调用侧自动推导 M。
#[doc(hidden)]
pub struct DefaultSystem<M>(
    /// # 用途
    /// 仅携带函数签名，不拥有值。
    std::marker::PhantomData<fn() -> M>,
);

/// # 用途
/// 已配置的构建器登记标记；调用侧自动推导 M。
#[doc(hidden)]
pub struct ConfiguredSystem<M>(
    /// # 用途
    /// 仅携带函数签名，不拥有值。
    std::marker::PhantomData<fn() -> M>,
);

mod system_source {
    use super::{InstallError, SystemStage};

    /// # 用途
    /// 按输入类别实现同一个普通登记流程，外部不能扩展登记路径。
    pub trait Sealed<M>: Sized {
        /// # 用途
        /// self 是待接管输入，stage 是静止阶段。成功返回稳定槽位；拒绝归还 self。
        fn install(self, stage: &mut SystemStage) -> Result<usize, InstallError<Self>>;
    }
}
/// 阶段内一个系统槽：实例及最近一次准备的展开权限。
pub(crate) struct StageSystem {
    /// 本阶段已使用身份；注销后仍保留，不允许重新登记同一身份。
    pub(crate) id: crate::system::SystemId,
    /// 活动系统实例；None 为已注销空槽，永不复用或压缩。初始化失败的实例仍为 Some 并拒绝准备。
    /// 不跨阶段共享；注销完整清偿后释放函数/配置，panic 时停止，不能把空槽误判为已安全清偿。
    pub(crate) system: Option<SystemObject>,
    /// 最近一次成功准备展开的权限；准备开始即清空，失败保持为空。
    pub(crate) resolved: Vec<ResolvedAccess>,
}
impl StageSystem {
    /// 返回系统实例的可变借用；不改变构建模式能力，也不授予跨线程共享能力。
    pub(crate) fn system_mut(&mut self) -> Option<&mut (dyn System + '_)> {
        Self::system_mut_inner(self)
    }
}
/// 阶段入口准备完成后的借用，不能跨本阶段执行保存或移作另一 World 使用。
pub(crate) struct PreparedStage<'s> {
    /// 独占本阶段系统和长期状态，保证独占本次执行；启动前可增量刷新已初始化系统，不重复初始化或重排。
    pub(crate) stage: &'s mut SystemStage,
    // 计划单源保存在 stage.ordering，不另存副本；有效性由入口准备保证。
}
impl SystemStage {
    /// # 用途
    /// 声明一个公共组；允许组暂时为空，供其他插件引用。
    pub fn declare_group(&mut self, group: crate::stage_compose::SystemGroup) {
        self.composition.groups.entry(group).or_default();
    }

    /// # 用途
    /// 把已登记的 System 加入公共组，不改变其分支激活规则。
    pub fn in_group(
        &mut self,
        system: usize,
        group: crate::stage_compose::SystemGroup,
    ) -> Result<(), EcsError> {
        if self
            .systems
            .get(system)
            .is_none_or(|slot| slot.system.is_none())
        {
            return Err(pi_ecs_types::error::classified_error(
                pi_ecs_types::error::ErrorKind::NotFound,
                "System slot is not active",
            ));
        }
        let members = self.composition.groups.entry(group).or_default();
        if !members.contains(&system) {
            members.push(system);
        }
        Ok(())
    }

    /// # 用途
    /// 等 first 的活跃成员收束后才执行 second 的活跃成员。组可稍后登记。
    pub fn group_before(
        &mut self,
        first: crate::stage_compose::SystemGroup,
        second: crate::stage_compose::SystemGroup,
    ) {
        self.composition.group_edges.push((first, second));
    }

    /// # 用途
    /// 将 group 排在 predecessor 之后。
    pub fn group_after(
        &mut self,
        group: crate::stage_compose::SystemGroup,
        predecessor: crate::stage_compose::SystemGroup,
    ) {
        self.group_before(predecessor, group);
    }
    /// # 用途
    /// 登记单位输入、bool 输出的条件 System，随后用组合将其绑定到分支。
    pub fn add_condition<S: StageSystemBound + 'static>(
        &mut self,
        system: S,
    ) -> Result<usize, InstallError<S>> {
        Self::add_system_slot(self, system, true)
    }

    /// # 用途
    /// 追加一个控制流组合；没有被组合引用的普通 System 仍自动排序。
    pub fn compose(&mut self, step: crate::stage_compose::Step) {
        self.composition.roots.push(step);
    }

    /// # 用途
    /// 用登记槽添加顺序约束；顺序边不激活系统。
    pub fn before(&mut self, first: usize, second: usize) {
        self.composition.before.push((first, second));
    }

    /// # 用途
    /// 让 system 在 predecessor 之后执行；等价于 before(predecessor, system)。
    /// 只增加顺序约束，不激活未选中的分支。
    pub fn after(&mut self, system: usize, predecessor: usize) {
        self.before(predecessor, system);
    }
    /// # 用途
    /// 采用显式控制图编排普通 System、条件和分支。
    pub fn new_graph(id: StageId, executor: ExecutorId) -> Self {
        let mut stage = Self::new(id, executor);
        stage.graph = Some(crate::behavior::GraphStage::new(id, executor));
        stage
    }

    /// # 用途
    /// 装配本阶段的图模式。阶段安装后不交出图的所有权。
    pub fn graph_config(&mut self) -> Option<&mut crate::behavior::GraphStage> {
        self.graph.as_mut()
    }
    /// # 用途
    /// 设置共享写的排序策略并使旧执行计划失效；在两次阶段运行之间调用。
    pub fn set_write_policy(&mut self, policy: StageWritePolicy) {
        self.set_write_policy_inner(policy)
    }

    /// # 用途
    /// 在组装期安装一个阶段入口图；已有图时拒绝，不替换实例或清偿已发布状态。
    /// 入口图不得绑定帧间就绪队列；单位根可以从应用定时器取本次到期整批。
    pub fn set_entry_flow(
        &mut self,
        flow: crate::inter_frame::SystemFlow,
    ) -> Result<(), StageFlowInstallError> {
        self.set_entry_flow_inner(flow)
    }
    /// # 用途
    /// 只读检查组装身份/索引：系统历史身份唯一、活动对象 id 与槽身份一致，空槽不参与派发。
    /// 不访问 World，不 initialize/prepare、消费初值或构图；返回首个错误，不修改对象。
    /// 不保证参数组件/资源存在、别名合法或具有快照能力，这些由各自生命周期入口验证。
    pub(crate) fn validate_configuration(&self) -> Result<(), EcsError> {
        self.validate_configuration_inner()
    }

    /// # 用途
    /// 宿主在两次运行之间注销 id；world 为绑定 World，Idle/Stopped，无任务/参数借用。
    /// 未登记返回 Err 且不失效缓存；已注销返回 Ok，幂等。已初始化实例通过 System::unregister 清偿。
    /// 已初始化实例先核对 World 身份，异源不撤销缓存/不消费实例；核对成功才撤销排序并消费状态。
    /// 未初始化只释放配置，正常诊断也完成清偿并留下 None 空槽。
    /// 保留身份/槽位，不复用；不 flush/settle/分配 tick，归零留待维护或关闭。
    /// 内部故障/析构 panic 停止 World，不承诺可继续；不能只丢系统对象跳过参数注销。
    pub fn unregister_system(
        &mut self,
        id: crate::system::SystemId,
        world: &mut World,
    ) -> Result<(), EcsError> {
        self.unregister_system_inner(id, world)
    }
    /// # 用途
    /// 返回 slot 对应的历史身份，供宿主调用 unregister_system；注销空槽仍返回原 ID，越界返回 None。
    /// 只读，不提供图节点身份，不验证 World，也不改变组合引用；注销仍按原入口校验。
    pub fn system_id_at(&self, slot: usize) -> Option<crate::system::SystemId> {
        self.system_id_at_inner(slot)
    }
    /// # 用途
    /// 静止点注销全部系统，按登记顺序清偿；world 是原绑定 World，Idle/Stopped 且无活参数。
    /// 先通过 SystemFlow::close 清偿入口图，仅在图达到 Closed 时解除关联。图的清偿作用域负责展开标停。
    /// 图返回正常诊断时也继续注销普通系统，按清偿顺序返回首个诊断。
    /// 各系统正常返回 Err 仍继续其余注销并返回首个诊断；已消费系统不重复注销，清空排序缓存。
    /// 内部故障/panic 停止，不假装完成；不关闭 World、不维护实体、不运行系统。
    pub(crate) fn unregister(&mut self, world: &mut World) -> Result<(), EcsError> {
        self.unregister_inner(world)
    }
    /// id 为本调度阶段编号，executor 为目标执行器编号；构造空阶段，不隐式添加系统。
    /// 编号归属和重复检查由 Schedule::add_stage 执行，不开始运行。
    pub fn new(id: StageId, executor: ExecutorId) -> Self {
        Self::new_inner(id, executor)
    }
    /// # 用途
    /// system 可为默认配置的函数/闭包、已配置的 SystemBuilder 或未初始化的普通系统实例。
    /// 仅于阶段静止时追加，成功返回稳定槽位，可用于 before/after；不访问 World 或运行函数。
    /// 函数和构建器自动分配阶段内 ID；已构建实例保留 ID，历史 ID 与槽位在注销后仍不复用。
    /// 拒绝归还原输入，不构造默认配置，不占编号或槽位，不撤销排序缓存；成功才撤销缓存。
    /// 输入、参数描述、拥有型配置与签名标记必须满足存入阶段的静态寿命。
    /// 图阶段返回 Unsupported；已构建实例不是未初始化状态时返回 InvalidState。
    /// 非普通端口返回 InvalidInput；已构建实例的历史 ID 冲突返回 AlreadyExists；
    /// 自动来源没有可用编号时返回 ResourceExhausted。按此顺序检查适用项。
    /// 端口声明与 Default 的 panic 原样传播，未提交阶段状态，不以 InstallError 归还输入。
    pub fn add_system<S: StageSystemSource<M>, M>(
        &mut self,
        system: S,
    ) -> Result<usize, InstallError<S>> {
        // 设计已确认：自动来源先拒绝图阶段，再读取一次端口、拒绝非普通端口，再只读选 ID；
        // 任一 Err 都归还原输入。校验完成才创建默认配置/消费原输入，以同一端口值构造实例，
        // 经 append_system_slot 追加并失效两项缓存，之后才推进编号游标。预构建实例保留原检查并共用追加。
        Self::add_system_inner(self, system)
    }
    /// # 用途
    /// 接管前检查没有已消费配置的活动系统、也没有绑定的入口图。
    pub(crate) fn validate_install(&self) -> Result<(), EcsError> {
        self.validate_install_inner()
    }
    /// # 用途
    /// world 不得同时由另一 Schedule 运行或被宿主结构修改；上一阶段已完全收束。
    /// 仅 Some 活动槽参与准备，None 空槽跳过；计划仍使用原稳定槽位，不把紧凑活动索引当作槽号。
    /// 第一遍按登记顺序调用全部活动 System::initialize，首错停止，之前成功登记保留，后续本次不尝试。
    /// 第一遍完整包在 World::parameter_registration_scope 中，以 ParamRegistration 包装受限能力；
    /// 不临时退回 Idle，不借整份 World 给参数，不在 prepare/启动前刷新中再次打开登记作用域。
    /// 初始化全部成功后登记集合稳定，调用 World::apply_tracking 汇总全 World 而非仅本阶段需求。
    /// 应用失败本阶段不运行；第二遍逐系统 prepare，同步 Query/Alter 和权限。
    /// 两遍完成前不派发任何系统；第二遍不新增/注销生产者或订阅，启动前刷新同样不得初始化。
    /// 每次准备按当前已发布原型重新展开：Query/Lookup 使用本次匹配原型。
    /// Alter 额外纳入固定增删将发布的源/目标原型；原型或 Alter 目标变化会改变计划波次。
    /// 通过 StagePlan::ordering_archetypes 推导潜在闭包，再由 System::ordering_access 展开排序权限。
    /// 构造按登记顺序的活动权限与永久槽号映射，build_ordering 输出直接使用永久槽号。
    /// 以 StagePlan::build_ordering 更新缓存；系统登记/注销直接失效，绑定期声明固定；恢复重绑由布局代次失效。
    /// 一个系统准备失败只删除其本次声明并不运行，不回滚已成功的控制变更。
    /// 已成功控制变更不因后续准备失败回滚；专门执行图的驱动设计暂不展开。
    /// 准备失败不运行系统，不改变组件值；阶段内点查不承担全局同步。
    /// Alter::prepare 仅生成逻辑目标计划，阶段准备不创建原型组合闭包，不改变布局代次。
    /// 实际转换首次命中时才创建目标 variant；必须持排他结构能力，不能与活查询/组件借用重叠扩容。
    /// 未发布目标用 OrderingArchetypes/OrderingAccess 的逻辑序号，不冒充真实 ArchetypeId。
    /// 单线程在冲突结果结束后直接创建；每个系统启动前同步已发布原型，普通已绑定视图不自动刷新。
    /// ParamSet 每次成员重绑必须同步当前已发布结构，Alter 同时重建遍历快照并重证表顺序；有序后续系统也须看见前序目标及成员。
    /// 普通系统持布局读授权，可按已有值权限并行；结构写与任何其他系统不在同波。
    /// 同系统参数共用一次布局授权，仍校验源/目标与值访问别名；不得在写授权内重取读锁。
    /// 阶段入口比较 ordering_snapshot；变化时调用系统展开权限并重算排序，包含 Alter 潜在目标闭包。
    /// 入口成功后顺序固定；执行中新原型同步后续系统匹配及当前系统 ParamSet 按需重绑，下一次进入阶段才据新总量重排。
    /// 并行启动的系统无前后可见性承诺；须明确同步顺序后才称后续系统，不能按线程启动时间推导。
    pub(crate) fn prepare(&mut self, world: WorldRef<'_>) -> Result<PreparedStage<'_>, EcsError> {
        Self::prepare_inner(self, world)
    }
    /// 正常返回时本阶段所有任务及作用域发布已完成，不自动执行 settle。
    /// 准备失败不执行，执行失败不继续下一阶段；引用和 guard 必须在阶段返回前释放。
    pub(crate) fn run(
        &mut self,
        world: WorldRef<'_>,
        executor: &mut Executor,
    ) -> Result<(), EcsError> {
        /* 设计已确认：
        若有 entry_flow，在父根 Running 中先完成它的一次入口执行，再做下述普通系统准备和运行；错误走阶段失败出口。
        上一阶段已结束，按活动槽顺序 initialize；首错终止，本轮不运行系统，不回滚之前成功登记。
        全部初始化成功形成登记屏障，汇总追踪需求，再按活动槽 prepare；任何错误不生成 PreparedStage。
        后续启动前刷新只 prepare，不初始化/增删登记；不复用跨屏障的运行视图、业务引用或授权。
        同源冻结容器根可按 QueryState 协议长期缓存，不得缓存可搬移值/tick 缓冲地址。
        比较 World 身份/布局代次/原型总量；登记/注销直接使缓存失效，不维护参数/系统排序版本。
        任一不同或无缓存：构造潜在闭包、展开权限、构图；全部成功后一次发布快照与排序。
        全部相同：复用排序，仍建立本次授权/视图；不复用失效缓冲指针或跳过资源/订阅有效性检查。
        多例结构版本独立于原型快照；prepare 核对生产者映射，变化只重绑本参数，不重排。
        失败保留旧缓存最多供下次比较，本次绝不可派发；不能提前把缓存快照更新为新值。
        入口按排序快照变化重建含潜在目标的计划；执行中只刷新系统匹配和授权，不重排剩余系统。
        执行器只消费当前有效波次；波内按执行器能力串行或并行，不独立猜测动态权限。
        Parallel 的可行性由构建模式与计划决定，不按单个系统登记降级；rc 已在构造执行器时拒绝。
        将 PreparedStage 交给 Executor::execute；只允许启动前刷新匹配/授权，不重复初始化或阶段排序。
        等待任务、Alter 作用域发布和全部参数借用/guard 结束。
        成功阶段调用 flush_destruction_in_run：先回收可释放通知旧值，再收束其与系统产生的全部归零级联。
        新 Removed 有读者则留待后续消费，无读者值直接释放；最后回收身份槽，完成后进入下一阶段。
        参数/准备错误及 panic 不调用正常阶段末收束，部分已发布结果保留。
        共享 World 的维护授权待接通，不能强转 &mut World；本轮不改造执行图驱动。
        本方法不启动其他阶段，不固定每阶段 settle，不支持另一 Schedule 同时运行同一 World。
        */
        Self::run_inner(self, world, executor)
    }
}
