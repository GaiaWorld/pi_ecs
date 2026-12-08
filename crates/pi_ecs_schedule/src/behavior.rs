//! Entity behavior templates and synchronous ECS-driven graph turns.
#[path = "behavior_inner.rs"]
mod behavior_inner;

pub use behavior_graph as graph;
use graph::{BehaviorContext, BehaviorGraph, GraphResult, NodeId};
use pi_ecs_core::component::{Component, PlainAccess};
use pi_ecs_types::entity::Entity;

use crate::system::System;
use crate::{executor::ExecutorId, stage::StageId};
use behavior_graph::BehaviorGraphImpl;
pub(crate) use behavior_inner::call as run_system;
use pi_ecs_types::error::EcsError;
use std::{any::Any, collections::HashMap};

type NativeGraph = BehaviorGraphImpl<BehaviorGraphContext, graph::NoPersistence, false>;
type CollectWake = fn(Box<dyn Any>) -> Result<Vec<WakeResult>, EcsError>;

struct Action {
    system: Box<dyn System>,
    wake: Option<usize>,
}

struct Wake {
    id: WakeId,
    system: Box<dyn System>,
    collect: CollectWake,
    pending: usize,
}

struct Wait {
    wake: usize,
    node: NodeId,
    event: String,
}

struct Instance {
    binding: u64,
    generation: u64,
    graph: Box<NativeGraph>,
    waits: HashMap<WaitId, Wait>,
}

/// # 用途
/// 为绑定实体执行独立的行为图。
pub struct BehaviorStage {
    id: StageId,
    executor: ExecutorId,
    templates: HashMap<TemplateId, Template>,
    actions: HashMap<ActionId, Action>,
    action_order: Vec<ActionId>,
    wakes: Vec<Wake>,
    scan: Box<dyn System>,
    probe: Box<dyn System>,
    instances: HashMap<Entity, Instance>,
    ready: Vec<(usize, WakeResult)>,
    closed: bool,
}

type Template = Box<dyn Fn(&mut TemplateBuilder<'_>) -> GraphResult<()>>;

/// # 用途
/// 用行为图控制节点组织单位输入系统；当前按串行方式执行图中的独立分支。
pub struct GraphStage {
    id: crate::stage::StageId,
    executor: crate::executor::ExecutorId,
    template: Option<Template>,
    systems: Vec<(ActionId, Box<dyn crate::system::System>)>,
    started: bool,
    closed: bool,
}

/// # 用途
/// 选择行为阶段中已登记的一张模板。
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct TemplateId(u64);

/// # 用途
/// 将图节点绑定到所属阶段的 System 实例。
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct ActionId(u64);

/// # 用途
/// 标识阶段内可为多个动作提供结果的唤醒 System。
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct WakeId(u64);

/// # 用途
/// 标识一次具体的动作调用，避免迟到结果命中后续等待。
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct WaitId {
    binding: u64,
    node: NodeId,
    generation: u64,
}

impl WaitId {
    /// # 用途
    /// 返回本次等待所属的原生图节点。
    pub fn node(self) -> NodeId {
        self.node
    }

    /// # 用途
    /// 区分同一绑定下节点的多次调用。
    pub fn generation(self) -> u64 {
        self.generation
    }
}

/// # 用途
/// 选择实体的行为模板。运行状态由阶段按实体及绑定保存。
pub struct Behavior {
    /// # 用途
    /// 在所属阶段选择模板。
    template: TemplateId,
    /// # 用途
    /// 区分同一实体先后的行为绑定，即使新旧模板相同。
    binding: u64,
}

impl Behavior {
    /// # 用途
    /// 为当前实体建立一份新绑定，旧绑定的等待作废。
    pub fn new(template: TemplateId) -> Self {
        Self::new_inner(template)
    }

    /// # 用途
    /// 读取当前选中的模板身份。
    pub fn template(&self) -> TemplateId {
        self.template
    }
}

impl Component for Behavior {
    type Access = PlainAccess;
}

/// # 用途
/// 向行为图报告业务成功或失败。实体业务数据可放在 ECS 组件中。
pub type ActionResult = Result<(), ()>;

/// # 用途
/// 告知图本次动作已完成或应转入等待。
pub enum ActionOutcome {
    /// # 用途
    /// 本次动作立即完成，图可继续推进。
    Done(ActionResult),
    /// # 用途
    /// 等绑定的唤醒 System 提交本次动作的结果。
    Running,
}

/// # 用途
/// 将一个业务结果交还给一次等待中的动作调用。
pub struct WakeResult {
    /// # 用途
    /// 定位实体的图实例。
    pub entity: Entity,
    /// # 用途
    /// 在实体图中定位本次等待。
    pub wait: WaitId,
    /// # 用途
    /// 驱动行为图后继控制流。
    pub result: ActionResult,
}

/// # 用途
/// 动作 System 发出请求时取得等待标识，供唤醒 System 交付结果。
pub fn current_wait_id() -> Option<WaitId> {
    behavior_inner::current_wait_id()
}

/// # 用途
/// 图由 ECS 阶段和显式唤醒驱动，不提供图内时钟。
pub struct BehaviorGraphContext {
    _private: (),
}

impl BehaviorContext for BehaviorGraphContext {
    /// # 用途
    /// 派生一个同样无状态的图上下文。
    fn fork(&self) -> Self {
        Self { _private: () }
    }
    /// # 用途
    /// 图没有内部时钟，返回固定的零值。
    fn now(&self) -> u64 {
        0
    }
    /// # 用途
    /// 唤醒由 ECS 驱动，此入口不记录命名事件。
    fn set_event(&mut self, _: &str) {}
    /// # 用途
    /// 图不保存命名事件，清除操作无状态。
    fn clear_event(&mut self, _: &str) {}
}

/// # 用途
/// 构建阶段驱动的原生图；模板构造器需要能重复生成同样的拓扑。
pub struct TemplateBuilder<'a> {
    graph: &'a BehaviorGraph<BehaviorGraphContext>,
    actions: &'a mut Vec<ActionId>,
}

impl TemplateBuilder<'_> {
    /// # 用途
    /// 配置原生控制节点与连边。阶段负责进入图和派发唤醒。
    pub fn graph(&self) -> &BehaviorGraph<BehaviorGraphContext> {
        self.graph
    }

    /// # 用途
    /// 挂接动作 System 节点。模板校验时确认系统属于本阶段。
    pub fn add_action(
        &mut self,
        name: impl Into<String>,
        action: ActionId,
        parent: Option<NodeId>,
    ) -> GraphResult<NodeId> {
        self.add_action_inner(name, action, parent)
    }

    /// # 用途
    /// 按条件和两个分支的顺序登记子节点，执行时只走选中的分支。
    pub fn add_branch(
        &self,
        name: impl Into<String>,
        parent: Option<NodeId>,
    ) -> GraphResult<NodeId> {
        self.add_branch_inner(name, parent, true)
    }

    /// # 用途
    /// 先登记条件，再登记条件成功时运行的子节点。
    pub fn add_run_if(
        &self,
        name: impl Into<String>,
        parent: Option<NodeId>,
    ) -> GraphResult<NodeId> {
        self.add_branch_inner(name, parent, false)
    }
}
