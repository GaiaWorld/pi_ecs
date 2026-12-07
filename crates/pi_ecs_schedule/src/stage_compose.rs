//! 普通阶段的组合式控制流。
use crate::{
    stage::SystemStage,
    stage_plan::{OrderingRelation, StagePlan},
    system::{SystemInput, SystemInputKind},
};
use pi_ecs_core::world::World;
use pi_ecs_types::error::{classified_error, EcsError, ErrorKind};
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
    System(usize),
    Chain(Vec<Step>),
    Group(Vec<Step>),
    Branch {
        condition: usize,
        yes: Box<Step>,
        no: Option<Box<Step>>,
    },
}

impl From<usize> for Step {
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

#[derive(Default)]
pub(crate) struct Composition {
    pub(crate) roots: Vec<Step>,
    pub(crate) before: Vec<(usize, usize)>,
    pub(crate) groups: HashMap<SystemGroup, Vec<usize>>,
    pub(crate) group_edges: Vec<(SystemGroup, SystemGroup)>,
}

impl Composition {
    pub(crate) fn is_empty(&self) -> bool {
        self.roots.is_empty() && self.before.is_empty() && self.group_edges.is_empty()
    }

    pub(crate) fn references(&self, slot: usize) -> bool {
        self.before.iter().any(|&(a, b)| a == slot || b == slot)
            || self.roots.iter().any(|step| step.references(slot))
    }
}

impl Step {
    fn references(&self, slot: usize) -> bool {
        match self {
            Self::System(system) => *system == slot,
            Self::Chain(steps) | Self::Group(steps) => {
                steps.iter().any(|step| step.references(slot))
            }
            Self::Branch { condition, yes, no } => {
                *condition == slot
                    || yes.references(slot)
                    || no.as_ref().is_some_and(|step| step.references(slot))
            }
        }
    }
}

struct Plan {
    edges: Vec<Vec<bool>>,
    guards: Vec<Vec<(usize, bool)>>,
    used: Vec<bool>,
    active: Vec<bool>,
}

fn invalid(message: impl Into<String>) -> EcsError {
    classified_error(ErrorKind::InvalidInput, message)
}

impl Plan {
    fn visit(
        &mut self,
        step: &Step,
        guards: &mut Vec<(usize, bool)>,
        stage: &SystemStage,
    ) -> Result<Vec<usize>, EcsError> {
        match step {
            Step::System(slot) => {
                self.leaf(*slot, guards, stage, false)?;
                Ok(vec![*slot])
            }
            Step::Group(steps) | Step::Chain(steps) => {
                let ordered = matches!(step, Step::Chain(_));
                let mut all: Vec<usize> = Vec::new();
                for step in steps {
                    let next = self.visit(step, guards, stage)?;
                    if ordered {
                        for &a in &all {
                            for &b in &next {
                                self.edges[a][b] = true;
                            }
                        }
                    }
                    all.extend(next);
                }
                Ok(all)
            }
            Step::Branch { condition, yes, no } => {
                self.leaf(*condition, guards, stage, true)?;
                let mut all = vec![*condition];
                for (arm, choice) in [(Some(yes.as_ref()), true), (no.as_deref(), false)] {
                    if let Some(arm) = arm {
                        guards.push((*condition, choice));
                        let children = self.visit(arm, guards, stage)?;
                        guards.pop();
                        for &child in &children {
                            self.edges[*condition][child] = true;
                        }
                        all.extend(children);
                    }
                }
                Ok(all)
            }
        }
    }

    fn leaf(
        &mut self,
        slot: usize,
        guards: &[(usize, bool)],
        stage: &SystemStage,
        condition: bool,
    ) -> Result<(), EcsError> {
        let system = stage
            .systems
            .get(slot)
            .and_then(|entry| entry.system.as_ref())
            .ok_or_else(|| invalid("composition refers to an inactive system"))?;
        if self.used[slot] || (system.ports().output == Some(TypeId::of::<bool>())) != condition {
            return Err(invalid(
                "composition requires each System once in its declared role",
            ));
        }
        self.used[slot] = true;
        self.guards[slot] = guards.to_vec();
        Ok(())
    }

    fn build(stage: &SystemStage) -> Result<Self, EcsError> {
        let n = stage.systems.len();
        let mut plan = Self {
            edges: vec![vec![false; n]; n],
            guards: vec![Vec::new(); n],
            used: vec![false; n],
            active: stage
                .systems
                .iter()
                .map(|slot| slot.system.is_some())
                .collect(),
        };
        for step in &stage.composition.roots {
            plan.visit(step, &mut Vec::new(), stage)?;
        }
        for (slot, entry) in stage.systems.iter().enumerate() {
            if entry
                .system
                .as_ref()
                .is_some_and(|system| system.ports().output.is_some())
                && !plan.used[slot]
            {
                return Err(invalid("condition is not attached to a branch"));
            }
        }
        for &(a, b) in &stage.composition.before {
            if !plan.active.get(a).copied().unwrap_or(false)
                || !plan.active.get(b).copied().unwrap_or(false)
            {
                return Err(invalid("before refers to an inactive system"));
            }
            plan.edges[a][b] = true;
        }
        plan.add_group_edges(&stage.composition)?;
        plan.closure();
        if plan.cyclic() {
            return Err(invalid("explicit stage dependencies form a cycle"));
        }
        Ok(plan)
    }

    fn add_group_edges(&mut self, composition: &Composition) -> Result<(), EcsError> {
        let mut successors = HashMap::<SystemGroup, Vec<SystemGroup>>::new();
        for &(first, second) in &composition.group_edges {
            for group in [first, second] {
                if !composition.groups.contains_key(&group) {
                    return Err(invalid(format!("unknown system group: {}", group.1)));
                }
            }
            successors.entry(first).or_default().push(second);
        }
        for (&first, direct) in &successors {
            let mut pending = direct.clone();
            let mut visited = std::collections::HashSet::new();
            while let Some(second) = pending.pop() {
                if second == first {
                    return Err(invalid("system group dependencies form a cycle"));
                }
                if !visited.insert(second) {
                    continue;
                }
                if let Some(next) = successors.get(&second) {
                    pending.extend(next);
                }
                for &a in &composition.groups[&first] {
                    for &b in &composition.groups[&second] {
                        if self.active[a] && self.active[b] {
                            self.edges[a][b] = true;
                        }
                    }
                }
            }
        }
        Ok(())
    }

    fn closure(&mut self) {
        for via in 0..self.edges.len() {
            for a in 0..self.edges.len() {
                if self.edges[a][via] {
                    for b in 0..self.edges.len() {
                        self.edges[a][b] |= self.edges[via][b];
                    }
                }
            }
        }
    }

    fn cyclic(&self) -> bool {
        self.edges.iter().enumerate().any(|(i, row)| row[i])
    }

    fn exclusive(&self, a: usize, b: usize) -> bool {
        self.guards[a]
            .iter()
            .any(|&(c, value)| self.guards[b].contains(&(c, !value)))
    }

    fn phase_ready(&self, slot: usize, done: &[bool], choices: &[Option<bool>]) -> bool {
        !done[slot]
            && self.guards[slot]
                .iter()
                .all(|&(cond, value)| choices[cond] == Some(value))
            && self
                .edges
                .iter()
                .enumerate()
                .all(|(source, edges)| !edges[slot] || done[source])
    }
}

pub(crate) fn validate(stage: &SystemStage) -> Result<(), EcsError> {
    Plan::build(stage).map(drop)
}

pub(crate) fn run(stage: &mut SystemStage, world: &mut World) -> Result<(), EcsError> {
    let mut plan = Plan::build(stage)?;
    world.parameter_registration_scope(|access| {
        let mut registration = crate::system_param::ParamRegistration::new(access);
        for system in stage
            .systems
            .iter_mut()
            .filter_map(|slot| slot.system.as_mut())
        {
            system.initialize(&mut registration)?;
        }
        Ok(())
    })?;
    world.apply_tracking()?;
    let trees: Vec<_> = stage
        .systems
        .iter()
        .filter_map(|slot| slot.system.as_ref())
        .map(|system| system.planning_declaration(world))
        .collect::<Result<_, _>>()?;
    let logical = StagePlan::ordering_archetypes(world, &trees.iter().collect::<Vec<_>>())?;
    let access = stage
        .systems
        .iter()
        .map(|slot| {
            slot.system
                .as_ref()
                .map(|system| system.planning_ordering_access(&logical))
                .transpose()
        })
        .collect::<Result<Vec<_>, _>>()?;
    let explicit = plan.edges.clone();
    for a in 0..access.len() {
        for b in a + 1..access.len() {
            let (Some(left), Some(right)) = (&access[a], &access[b]) else {
                continue;
            };
            if explicit[a][b] || explicit[b][a] || plan.exclusive(a, b) {
                continue;
            }
            match StagePlan::relation_with_policy(&logical, left, right, stage.write_policy) {
                OrderingRelation::Independent => {}
                OrderingRelation::EarlierFirst => plan.edges[a][b] = true,
                OrderingRelation::LaterFirst => plan.edges[b][a] = true,
            }
        }
    }
    plan.closure();
    if plan.cyclic() {
        return Err(invalid("combined stage dependencies form a cycle"));
    }
    let mut done: Vec<_> = plan.active.iter().map(|active| !active).collect();
    let mut choices = vec![None; done.len()];
    while done.contains(&false) {
        for slot in 0..done.len() {
            if plan.guards[slot]
                .iter()
                .any(|&(cond, value)| choices[cond] == Some(!value))
            {
                done[slot] = true;
            }
        }
        if !done.contains(&false) {
            break;
        }
        let slot = (0..done.len())
            .find(|&slot| plan.phase_ready(slot, &done, &choices))
            .ok_or_else(|| invalid("combined stage dependencies cannot make progress"))?;
        let system = stage.systems[slot]
            .system
            .as_mut()
            .expect("validated active slot");
        let condition = system.ports().output.is_some();
        let result = crate::behavior::run_system(system.as_mut(), world, SystemInput::Unit)?;
        if condition {
            choices[slot] = Some(
                *result
                    .and_then(|value| value.downcast::<bool>().ok())
                    .ok_or_else(|| invalid("condition must return a bool"))?,
            );
        }
        done[slot] = true;
    }
    Ok(())
}

pub(crate) fn is_condition(system: &dyn crate::system::System) -> bool {
    let ports = system.ports();
    ports.input == SystemInputKind::Unit && ports.output == Some(TypeId::of::<bool>())
}
