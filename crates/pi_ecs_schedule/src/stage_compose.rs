//! 普通阶段的组合式控制流。
#[path = "stage_compose_inner.rs"]
mod stage_compose_inner;

use crate::stage::SystemStage;
use pi_ecs_core::world::World;
use pi_ecs_types::error::EcsError;
use std::{any::TypeId, collections::HashMap};

/// # 用途
/// 以公开标记类型命名同一阶段中的 System 组，插件无需共享槽号。
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct SystemGroup(TypeId, &'static str);

impl SystemGroup {
    /// # 用途
    /// 使用由定义方公开的标记类型取得组身份。
    pub fn of<T: 'static>() -> Self {
        Self(TypeId::of::<T>(), std::any::type_name::<T>())
    }
}

/// # 用途
/// 用登记槽组织本轮的控制流；未纳入组合的普通系统仍参与自动排序。
pub enum Step {
    /// # 用途
    /// 执行指定登记槽的系统。
    System(
        /// # 用途
        /// 本阶段的系统槽号。
        usize,
    ),
    /// # 用途
    /// 按给定顺序执行子组合。
    Chain(
        /// # 用途
        /// 要依次执行的子组合。
        Vec<Step>,
    ),
    /// # 用途
    /// 组合多个无显式先后关系的子组合。
    Group(
        /// # 用途
        /// 同组的子组合。
        Vec<Step>,
    ),
    /// # 用途
    /// 根据条件系统的结果选择一个子组合。
    Branch {
        /// # 用途
        /// 返回布尔值的条件系统槽。
        condition: usize,
        /// # 用途
        /// 条件为真时执行的子组合。
        yes: Box<Step>,
        /// # 用途
        /// 条件为假时执行的可选子组合。
        no: Option<Box<Step>>,
    },
}

impl From<usize> for Step {
    /// # 用途
    /// 将系统槽号包装为单个组合步骤。
    fn from(slot: usize) -> Self {
        Self::System(slot)
    }
}

/// # 用途
/// 等前一个子组合收束后进入下一个。
pub fn chain(steps: impl IntoIterator<Item = Step>) -> Step {
    Step::Chain(steps.into_iter().collect())
}

/// # 用途
/// 子组合之间不额外指定顺序。
pub fn group(steps: impl IntoIterator<Item = Step>) -> Step {
    Step::Group(steps.into_iter().collect())
}

/// # 用途
/// 条件为真时执行主体，为假时跳过。
pub fn run_if(condition: usize, body: impl Into<Step>) -> Step {
    Step::Branch {
        condition,
        yes: Box::new(body.into()),
        no: None,
    }
}

/// # 用途
/// 求值一次并只进入选中的分支。
pub fn branch(condition: usize, yes: impl Into<Step>, no: impl Into<Step>) -> Step {
    Step::Branch {
        condition,
        yes: Box::new(yes.into()),
        no: Some(Box::new(no.into())),
    }
}

/// # 用途
/// 保存阶段登记的组合根、排序边和具名组。
#[derive(Default)]
pub(crate) struct Composition {
    /// # 用途
    /// 显式登记的组合根。
    pub(crate) roots: Vec<Step>,
    /// # 用途
    /// 系统槽之间的前后边。
    pub(crate) before: Vec<(usize, usize)>,
    /// # 用途
    /// 具名组登记的系统槽。
    pub(crate) groups: HashMap<SystemGroup, Vec<usize>>,
    /// # 用途
    /// 具名组之间的前后边。
    pub(crate) group_edges: Vec<(SystemGroup, SystemGroup)>,
}

impl Composition {
    /// # 用途
    /// 判断是否没有需要执行的显式组合和排序边。
    pub(crate) fn is_empty(&self) -> bool {
        self.is_empty_inner()
    }

    /// # 用途
    /// 判断组合根或系统级排序边是否引用此槽。
    pub(crate) fn references(&self, slot: usize) -> bool {
        self.references_inner(slot)
    }
}

/// # 用途
/// 校验阶段组合的槽、分组和排序约束。
pub(crate) fn validate(stage: &SystemStage) -> Result<(), EcsError> {
    stage_compose_inner::validate_inner(stage)
}

/// # 用途
/// 执行组合阶段，保留显式排序和条件分支。
pub(crate) fn run(stage: &mut SystemStage, world: &mut World) -> Result<(), EcsError> {
    stage_compose_inner::run_inner(stage, world)
}

/// # 用途
/// 判断系统是否具有无输入、返回布尔值的条件签名。
pub(crate) fn is_condition(system: &dyn crate::system::System) -> bool {
    stage_compose_inner::is_condition_inner(system)
}
