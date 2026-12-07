use super::*;
use crate::{
    executor::ExecutorId,
    stage::{InstallError, Stage, StageId},
    system::{
        OwnedInput, PortFunction, PortSignature, System, SystemId, SystemInput, SystemInputKind,
        UnitInput,
    },
    system_builder::SystemBuilder,
    system_param::ParamRegistration,
};
use graph::{
    BehaviorGraphImpl, BuildInfo, EntryStatus, EventPayload, EventType, Node, NodeInfo, NodeResult,
    Style,
};
use pi_ecs_core::{
    query::{Query, QueryEntityContext},
    world::World,
};
use pi_ecs_types::error::{classified_error, EcsError, ErrorKind};
use std::{
    any::{Any, TypeId},
    collections::HashMap,
};

type NativeGraph = BehaviorGraphImpl<BehaviorGraphContext, graph::NoPersistence, false>;
type Bindings = Vec<(Entity, TemplateId, u64)>;
type Template = Box<dyn Fn(&mut TemplateBuilder<'_>) -> GraphResult<()>>;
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

/// Runs one native behavior graph per bound entity using ordinary ECS Systems.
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

/// A stage whose unit-input Systems are arranged with behavior_graph control nodes.
/// Graph parallel nodes express independent branches; the current ECS build runs them serially.
pub struct GraphStage {
    id: StageId,
    executor: ExecutorId,
    template: Option<Template>,
    systems: Vec<(ActionId, Box<dyn System>)>,
    started: bool,
    closed: bool,
}

impl GraphStage {
    pub fn new(id: StageId, executor: ExecutorId) -> Self {
        Self {
            id,
            executor,
            template: None,
            systems: Vec::new(),
            started: false,
            closed: false,
        }
    }

    /// A plain System succeeds. Use an output port returning ActionResult for a condition.
    pub fn add_system<S: System + 'static>(
        &mut self,
        system: S,
    ) -> Result<ActionId, InstallError<S>> {
        let ports = system.ports();
        if self.started
            || self.closed
            || !system.is_uninitialized()
            || ports.input != SystemInputKind::Unit
            || (ports.output != Some(TypeId::of::<ActionResult>())
                && (ports.output.is_some() || ports.requires_flow))
            || self
                .systems
                .iter()
                .any(|(_, existing)| existing.id() == system.id())
        {
            return Err(InstallError {
                error: invalid("invalid graph System registration"),
                value: system,
            });
        }
        let id = ActionId(next_id());
        self.systems.push((id, Box::new(system)));
        Ok(id)
    }

    pub fn set_graph(
        &mut self,
        build: impl Fn(&mut TemplateBuilder<'_>) -> GraphResult<()> + 'static,
    ) -> Result<(), EcsError> {
        if self.started || self.closed {
            return Err(invalid("graph stage already used"));
        }
        build_graph(&build, |id| self.systems.iter().any(|(key, _)| *key == id))?;
        self.template = Some(Box::new(build));
        Ok(())
    }
}

impl Stage for GraphStage {
    fn validate_configuration(&self) -> Result<(), EcsError> {
        if self.template.is_none() || self.closed {
            Err(invalid("graph stage is unconfigured or closed"))
        } else {
            Ok(())
        }
    }
    fn validate_install(&self) -> Result<(), EcsError> {
        if self.started {
            return Err(invalid("graph stage already initialized"));
        }
        self.validate_configuration()
    }
    fn run(&mut self, cx: &mut crate::stage::StageRun<'_>) -> Result<(), EcsError> {
        let world = &mut *cx.world;
        self.started = true;
        let template = self
            .template
            .as_ref()
            .ok_or_else(|| invalid("graph stage is unconfigured"))?;
        let graph = build_graph(template, |id| {
            self.systems.iter().any(|(key, _)| *key == id)
        })?;
        world.parameter_registration_scope(|access| {
            let mut registration = ParamRegistration::new(access);
            for (_, system) in &mut self.systems {
                system.initialize(&mut registration)?;
            }
            Ok(())
        })?;
        world.apply_tracking()?;
        let mut fault = None;
        let mut dispatch = |id, _, _: &mut Option<String>| {
            if fault.is_some() {
                return NodeResult::Failure(());
            }
            let result = (|| {
                let (_, system) = self
                    .systems
                    .iter_mut()
                    .find(|(key, _)| *key == id)
                    .ok_or_else(|| invalid("unknown graph System"))?;
                let port = system.ports().output.is_some();
                let value = call(&mut **system, world, SystemInput::Unit)?;
                if port {
                    take::<ActionResult>(value)
                } else {
                    Ok(Ok(()))
                }
            })();
            match result {
                Ok(result) => node_result(result),
                Err(error) => {
                    fault = Some(error);
                    NodeResult::Failure(())
                }
            }
        };
        let result = DISPATCH.set(&mut dispatch, || graph.enter());
        if let Some(error) = fault {
            return Err(error);
        }
        if result.map_err(graph_error)? == EntryStatus::Running {
            return Err(invalid("ordinary graph stage cannot leave a pending node"));
        }
        // SAFETY: all synchronous graph actions and System parameters have been released.
        unsafe { world.flush_destruction_in_run() }
    }
    fn release_world(&mut self, cx: &mut crate::stage::StageTeardown<'_>) -> Result<(), EcsError> {
        let world = &mut *cx.world;
        world.parameter_unregistration_scope(|access| {
            let mut registration = ParamRegistration::new(access);
            let mut first = None;
            let mut foreign = false;
            for (_, system) in &mut self.systems {
                if let Err(error) = system.unregister(&mut registration) {
                    foreign |= crate::system::SystemRunContext::is_foreign_unregistration(&error);
                    first.get_or_insert(error);
                }
            }
            if !foreign {
                self.closed = true;
            }
            first.map_or(Ok(()), Err)
        })
    }
}

fn invalid(message: impl Into<String>) -> EcsError {
    classified_error(ErrorKind::InvalidInput, message)
}

fn graph_error(error: graph::GraphError) -> EcsError {
    classified_error(
        ErrorKind::InvalidState,
        format!("behavior graph: {error:?}"),
    )
}

fn build_graph(
    build: impl FnOnce(&mut TemplateBuilder<'_>) -> GraphResult<()>,
    has_action: impl Fn(ActionId) -> bool,
) -> Result<Box<NativeGraph>, EcsError> {
    let graph = NativeGraph::new_unstarted(BehaviorGraphContext { _private: () });
    let mut actions = Vec::new();
    build(&mut TemplateBuilder {
        graph: &graph,
        actions: &mut actions,
    })
    .map_err(graph_error)?;
    if actions.into_iter().any(|id| !has_action(id)) {
        return Err(invalid("graph uses a System from another stage"));
    }
    graph.build().map_err(graph_error)?;
    Ok(graph)
}

fn scan(
    _: (),
    query: Query<'_, (Entity, &'static Behavior)>,
) -> Option<Result<Bindings, EcsError>> {
    Some(query.iter().map(|items| {
        items
            .map(|(entity, behavior)| (entity, behavior.template, behavior.binding))
            .collect()
    }))
}

fn probe(
    entity: Entity,
    query: Query<'_, &'static Behavior>,
) -> Option<Result<Option<u64>, EcsError>> {
    Some(match query.get(entity) {
        Ok(behavior) => Ok(Some(behavior.binding)),
        Err(error) if error.downcast_ref::<QueryEntityContext>().is_some() => Ok(None),
        Err(error) => Err(error),
    })
}

impl BehaviorStage {
    /// Register `Behavior` in the World before freezing component registration.
    pub fn new(id: StageId, executor: ExecutorId) -> Result<Self, EcsError> {
        let scan =
            SystemBuilder::<_, PortSignature<Query<'static, (Entity, &'static Behavior)>>>::new(
                PortFunction::<_, UnitInput, Result<Bindings, EcsError>>::new(scan),
            )
            .build(SystemId(0))?;
        let probe = SystemBuilder::<_, PortSignature<Query<'static, &'static Behavior>>>::new(
            PortFunction::<_, OwnedInput<Entity>, Result<Option<u64>, EcsError>>::new(probe),
        )
        .build(SystemId(1))?;
        Ok(Self {
            id,
            executor,
            templates: HashMap::new(),
            actions: HashMap::new(),
            action_order: Vec::new(),
            wakes: Vec::new(),
            scan: Box::new(scan),
            probe: Box::new(probe),
            instances: HashMap::new(),
            ready: Vec::new(),
            closed: false,
        })
    }

    /// A unit-input System returning an owned iterator or collection. Each
    /// result names one action invocation; missing results leave waits pending.
    pub fn add_wake<I: IntoIterator<Item = WakeResult> + 'static, S: System + 'static>(
        &mut self,
        system: S,
    ) -> Result<WakeId, InstallError<S>> {
        if let Err(error) = self.check_system::<I, _>(&system, SystemInputKind::Unit) {
            return Err(InstallError {
                error,
                value: system,
            });
        }
        let id = WakeId(next_id());
        self.wakes.push(Wake {
            id,
            system: Box::new(system),
            pending: 0,
            collect: |value| Ok(take::<I>(Some(value))?.into_iter().collect()),
        });
        Ok(id)
    }

    fn check_system<O: 'static, S: System>(
        &self,
        system: &S,
        input: SystemInputKind,
    ) -> Result<(), EcsError> {
        let ports = system.ports();
        if !system.is_uninitialized()
            || ports.input != input
            || ports.output != Some(TypeId::of::<O>())
        {
            return Err(invalid("incorrect behavior System lifecycle or ports"));
        }
        let id = system.id();
        if id == self.scan.id()
            || id == self.probe.id()
            || self.actions.values().any(|action| action.system.id() == id)
            || self.wakes.iter().any(|wake| wake.system.id() == id)
        {
            return Err(invalid("duplicate behavior System identity"));
        }
        Ok(())
    }

    /// An Entity-input System returning ActionOutcome. Bind a wake System if
    /// it can return Running. User SystemIds 0 and 1 are reserved for queries.
    pub fn add_action<S: System + 'static>(
        &mut self,
        system: S,
        wake: Option<WakeId>,
    ) -> Result<ActionId, InstallError<S>> {
        if let Err(error) = self.check_system::<ActionOutcome, _>(
            &system,
            SystemInputKind::Owned(TypeId::of::<Entity>()),
        ) {
            return Err(InstallError {
                error,
                value: system,
            });
        }
        let wake = match wake {
            Some(id) => match self.wakes.iter().position(|wake| wake.id == id) {
                Some(slot) => Some(slot),
                None => {
                    return Err(InstallError {
                        error: invalid("wake System belongs to another stage"),
                        value: system,
                    })
                }
            },
            None => None,
        };
        let id = ActionId(next_id());
        self.actions.insert(
            id,
            Action {
                system: Box::new(system),
                wake,
            },
        );
        self.action_order.push(id);
        Ok(id)
    }

    /// Register a reusable builder. It must produce the same topology on
    /// each call; the stage validates it once here before creating instances.
    pub fn add_template(
        &mut self,
        build: impl Fn(&mut TemplateBuilder<'_>) -> GraphResult<()> + 'static,
    ) -> Result<TemplateId, EcsError> {
        self.build(&build)?;
        let id = TemplateId(next_id());
        self.templates.insert(id, Box::new(build));
        Ok(id)
    }

    pub fn pending_count(&self, id: WakeId) -> Option<usize> {
        self.wakes
            .iter()
            .find(|wake| wake.id == id)
            .map(|wake| wake.pending)
    }

    fn build(
        &self,
        build: &dyn Fn(&mut TemplateBuilder<'_>) -> GraphResult<()>,
    ) -> Result<Box<NativeGraph>, EcsError> {
        build_graph(build, |id| self.actions.contains_key(&id))
    }

    fn prune_bindings(&mut self, bindings: &Bindings) {
        let by_entity: HashMap<_, _> = bindings
            .iter()
            .map(|&(entity, _, binding)| (entity, binding))
            .collect();
        self.instances.retain(|entity, instance| {
            if by_entity.get(entity) == Some(&instance.binding) {
                return true;
            }
            for wait in instance.waits.values() {
                self.wakes[wait.wake].pending -= 1;
            }
            false
        });
    }

    fn bindings(&mut self, world: &mut World) -> Result<Bindings, EcsError> {
        take(call(&mut *self.scan, world, SystemInput::Unit)?)?
    }

    fn run_turn(&mut self, world: &mut World) -> Result<(), EcsError> {
        world.parameter_registration_scope(|access| {
            let mut registration = ParamRegistration::new(access);
            self.scan.initialize(&mut registration)?;
            self.probe.initialize(&mut registration)?;
            for id in &self.action_order {
                self.actions
                    .get_mut(id)
                    .unwrap()
                    .system
                    .initialize(&mut registration)?;
            }
            for wake in &mut self.wakes {
                wake.system.initialize(&mut registration)?;
            }
            Ok(())
        })?;
        world.apply_tracking()?;
        let bindings = self.bindings(world)?;
        self.prune_bindings(&bindings);

        let mut ran = false;
        for (slot, wake) in self.wakes.iter_mut().enumerate() {
            if wake.pending == 0 {
                continue;
            }
            ran = true;
            if let Some(output) = call(&mut *wake.system, world, SystemInput::Unit)? {
                self.ready.extend(
                    (wake.collect)(output)?
                        .into_iter()
                        .map(|result| (slot, result)),
                );
            }
        }
        let mut ready = HashMap::<_, Vec<_>>::new();
        for (slot, result) in self.ready.drain(..) {
            ready.entry(result.entity).or_default().push((slot, result));
        }
        for (entity, template, binding) in bindings {
            if !self.templates.contains_key(&template) {
                continue;
            }
            let results = ready.remove(&entity).unwrap_or_default();
            if results.is_empty() && self.instances.contains_key(&entity) {
                continue;
            }
            ran = true;
            if let Err(error) = self.advance(world, entity, template, binding, results) {
                self.ready.extend(ready.into_values().flatten());
                return Err(error);
            }
        }
        if ran && !self.instances.is_empty() {
            // One action may change a different entity's behavior. Retire that
            // binding now without starting the replacement in this stage entry.
            let current = self.bindings(world)?;
            self.prune_bindings(&current);
        }
        Ok(())
    }

    fn advance(
        &mut self,
        world: &mut World,
        entity: Entity,
        template: TemplateId,
        binding: u64,
        ready: Vec<(usize, WakeResult)>,
    ) -> Result<(), EcsError> {
        let current = match binding_at(&mut *self.probe, world, entity) {
            Ok(current) => current,
            Err(error) => {
                self.ready.extend(ready);
                return Err(error);
            }
        };
        let existing = self.instances.remove(&entity);
        if current != Some(binding) {
            if let Some(instance) = existing {
                for wait in instance.waits.values() {
                    self.wakes[wait.wake].pending -= 1;
                }
            }
            return Ok(());
        }
        let start = existing.is_none();
        let mut instance = match existing {
            Some(instance) => instance,
            None => Instance {
                binding,
                generation: 0,
                graph: self.build(&self.templates[&template])?,
                waits: HashMap::new(),
            },
        };
        let mut events = Vec::new();
        for (slot, result) in ready {
            if instance
                .waits
                .get(&result.wait)
                .is_some_and(|wait| wait.wake == slot)
            {
                let wait = instance.waits.remove(&result.wait).unwrap();
                self.wakes[slot].pending -= 1;
                events.push((wait, result.result));
            }
        }
        let graph = &*instance.graph;
        let waits = &mut instance.waits;
        let generation = &mut instance.generation;
        let mut fault = None;
        let mut dispatch = |action: ActionId, node: NodeId, event: &mut Option<String>| {
            if fault.is_some() {
                return NodeResult::Failure(());
            }
            let result = (|| {
                if binding_at(&mut *self.probe, world, entity)? != Some(binding) {
                    return Ok(NodeResult::Failure(()));
                }
                let action = self
                    .actions
                    .get_mut(&action)
                    .ok_or_else(|| invalid("unregistered action"))?;
                *generation = generation
                    .checked_add(1)
                    .ok_or_else(|| invalid("action wait generation exhausted"))?;
                let wait = WaitId {
                    binding,
                    node,
                    generation: *generation,
                };
                let value = ACTION_WAIT.set(&wait, || {
                    call(
                        &mut *action.system,
                        world,
                        SystemInput::Owned(Box::new(entity)),
                    )
                })?;
                match take::<ActionOutcome>(value)? {
                    ActionOutcome::Done(result) => Ok(node_result(result)),
                    ActionOutcome::Running => {
                        let wake = action
                            .wake
                            .ok_or_else(|| invalid("Running action has no wake System"))?;
                        self.wakes[wake].pending += 1;
                        let name = format!("ecs-action-{}", wait.generation);
                        *event = Some(name.clone());
                        waits.insert(
                            wait,
                            Wait {
                                wake,
                                node,
                                event: name,
                            },
                        );
                        Ok(NodeResult::Running)
                    }
                }
            })();
            match result {
                Ok(value) => value,
                Err(error) => {
                    fault = Some(error);
                    NodeResult::Failure(())
                }
            }
        };
        let graph_result = DISPATCH.set(&mut dispatch, || {
            if start {
                graph.enter()?;
            }
            for (wait, result) in events {
                if graph.wait_events(wait.node).contains(&wait.event) {
                    graph.event_re_enter_wait(&wait.event, &result, EventType::Modify)?;
                }
            }
            Ok(())
        });
        let result = match fault {
            Some(error) => Err(error),
            None => graph_result.map_err(graph_error),
        };
        let binding_now = if world.is_stopped() {
            Ok(None)
        } else {
            binding_at(&mut *self.probe, world, entity)
        };
        instance.waits.retain(|_, wait| {
            if matches!(&binding_now, Ok(Some(current)) if *current == binding)
                && result.is_ok()
                && instance.graph.wait_events(wait.node).contains(&wait.event)
            {
                return true;
            }
            self.wakes[wait.wake].pending -= 1;
            false
        });
        // Never replay a partially executed graph on a later turn.
        if matches!(&binding_now, Ok(Some(current)) if *current == binding) || binding_now.is_err()
        {
            self.instances.insert(entity, instance);
        }
        result.and(binding_now.map(|_| ()))
    }
}

impl Stage for BehaviorStage {
    fn validate_configuration(&self) -> Result<(), EcsError> {
        if self.closed {
            Err(invalid("behavior stage is closed"))
        } else {
            Ok(())
        }
    }
    fn validate_install(&self) -> Result<(), EcsError> {
        self.validate_configuration()?;
        if self.scan.is_uninitialized() {
            Ok(())
        } else {
            Err(invalid("behavior stage already initialized"))
        }
    }
    fn run(&mut self, cx: &mut crate::stage::StageRun<'_>) -> Result<(), EcsError> {
        let world = &mut *cx.world;
        self.run_turn(world)?;
        // SAFETY: this stage holds the parent run scope and all System calls have returned.
        unsafe { world.flush_destruction_in_run() }
    }
    fn release_world(&mut self, cx: &mut crate::stage::StageTeardown<'_>) -> Result<(), EcsError> {
        let world = &mut *cx.world;
        world.parameter_unregistration_scope(|access| {
            let mut registration = ParamRegistration::new(access);
            let mut first = None;
            let mut foreign = false;
            let mut close = |system: &mut dyn System| {
                if let Err(error) = system.unregister(&mut registration) {
                    foreign |= crate::system::SystemRunContext::is_foreign_unregistration(&error);
                    first.get_or_insert(error);
                }
            };
            close(&mut *self.scan);
            close(&mut *self.probe);
            for id in &self.action_order {
                close(&mut *self.actions.get_mut(id).unwrap().system);
            }
            for wake in &mut self.wakes {
                close(&mut *wake.system);
            }
            if !foreign {
                self.closed = true;
                self.instances.clear();
                self.ready.clear();
                for wake in &mut self.wakes {
                    wake.pending = 0;
                }
            }
            first.map_or(Ok(()), Err)
        })
    }
}

fn binding_at(
    probe: &mut dyn System,
    world: &mut World,
    entity: Entity,
) -> Result<Option<u64>, EcsError> {
    take(call(probe, world, SystemInput::Owned(Box::new(entity)))?)?
}

pub(crate) fn call(
    system: &mut dyn System,
    world: &mut World,
    input: SystemInput<'_>,
) -> Result<Option<Box<dyn Any>>, EcsError> {
    system.prepare(world)?;
    // SAFETY: BehaviorStage runs serially within the parent schedule scope. Each
    // call finishes its parameter session before the next call starts.
    let result = unsafe {
        world
            .next_system_tick()
            .and_then(|tick| system.run_with_input(world, tick, input))
    };
    if result.is_err() {
        world.stop_in_run().expect("stage owns the run scope");
    }
    result
}

fn take<O: 'static>(output: Option<Box<dyn Any>>) -> Result<O, EcsError> {
    output
        .and_then(|value| value.downcast::<O>().ok())
        .map(|value| *value)
        .ok_or_else(|| invalid("missing or invalid behavior System output"))
}

type Dispatch<'a> = dyn FnMut(ActionId, NodeId, &mut Option<String>) -> NodeResult<(), ()> + 'a;
scoped_tls_hkt::scoped_thread_local!(static mut DISPATCH: for<'a> &'a mut Dispatch<'a>);
scoped_tls_hkt::scoped_thread_local!(static ACTION_WAIT: WaitId);

pub(super) fn current_wait_id() -> Option<WaitId> {
    ACTION_WAIT.is_set().then(|| ACTION_WAIT.with(|id| *id))
}

pub(super) struct ActionNode(pub(super) ActionId);
impl Style for ActionNode {}

fn node_result(result: ActionResult) -> NodeResult<(), ()> {
    match result {
        Ok(()) => NodeResult::Success(()),
        Err(()) => NodeResult::Failure(()),
    }
}

impl Node<BehaviorGraphContext> for ActionNode {
    type Input = ();
    type ErrorInput = ();
    type Output = ();
    type ErrorOutput = ();
    type State = ();

    fn enter(
        &self,
        node: NodeInfo<'_, BehaviorGraphContext, ()>,
        _: NodeId,
        _: &(),
        _: &(),
    ) -> NodeResult<(), ()> {
        let mut event = None;
        let result = DISPATCH.with(|dispatch| dispatch(self.0, node.meta.id, &mut event));
        if let Some(event) = event {
            node.set_event_wait(event)
                .expect("register ECS action wait");
        }
        result
    }

    fn event_enter(
        &self,
        _: NodeInfo<'_, BehaviorGraphContext, ()>,
        _: &str,
        payload: &EventPayload,
        _: EventType,
        _: bool,
        _: &(),
        _: &(),
    ) -> NodeResult<(), ()> {
        payload
            .downcast_ref::<ActionResult>()
            .copied()
            .map_or(NodeResult::Failure(()), node_result)
    }
}

pub(super) struct BranchNode {
    pub(super) otherwise: bool,
}
impl Style for BranchNode {}

impl BranchNode {
    fn choose(
        &self,
        node: &NodeInfo<'_, BehaviorGraphContext, ()>,
        condition: EntryStatus,
    ) -> EntryStatus {
        let children = node.tree.children(node.meta.id);
        match condition {
            EntryStatus::Success => node.enter_child(children[1]).expect("enter branch arm"),
            EntryStatus::Failure if self.otherwise => {
                node.enter_child(children[2]).expect("enter branch arm")
            }
            EntryStatus::Failure => EntryStatus::Success,
            EntryStatus::Running => EntryStatus::Running,
        }
    }
}

fn as_node_result(status: EntryStatus) -> NodeResult<(), ()> {
    match status {
        EntryStatus::Success => NodeResult::Success(()),
        EntryStatus::Failure => NodeResult::Failure(()),
        EntryStatus::Running => NodeResult::Running,
    }
}

impl Node<BehaviorGraphContext> for BranchNode {
    type Input = ();
    type ErrorInput = ();
    type Output = ();
    type ErrorOutput = ();
    type State = ();

    fn build(&self, info: BuildInfo<'_, BehaviorGraphContext, ()>) -> GraphResult<()> {
        if info.tree.children(info.meta.id).len() == if self.otherwise { 3 } else { 2 } {
            return Ok(());
        }
        Err(graph::GraphError::Unsupported(
            "a branch requires a condition and its arm(s)".into(),
        ))
    }

    fn enter(
        &self,
        node: NodeInfo<'_, BehaviorGraphContext, ()>,
        _: NodeId,
        _: &(),
        _: &(),
    ) -> NodeResult<(), ()> {
        let condition = node
            .enter_child(node.tree.children(node.meta.id)[0])
            .expect("enter branch condition");
        as_node_result(self.choose(&node, condition))
    }

    fn re_enter(
        &self,
        node: NodeInfo<'_, BehaviorGraphContext, ()>,
        source: NodeId,
        status: EntryStatus,
        _: &(),
        _: &(),
    ) -> EntryStatus {
        if source == node.tree.children(node.meta.id)[0] {
            self.choose(&node, status)
        } else {
            status
        }
    }
}

impl crate::stage::StageRegistration for GraphStage {
    fn registration(&self) -> (StageId, Option<ExecutorId>) {
        (self.id, Some(self.executor))
    }
}

impl crate::stage::StageRegistration for BehaviorStage {
    fn registration(&self) -> (StageId, Option<ExecutorId>) {
        (self.id, Some(self.executor))
    }
}
