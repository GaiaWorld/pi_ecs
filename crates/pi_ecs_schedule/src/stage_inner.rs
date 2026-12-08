//! 阶段配对芯，经执行器壳协作，不调用另一芯。
#[cfg(test)]
mod configuration_tests {
    use crate::{
        executor::ExecutorId,
        local::Local,
        stage::{StageId, SystemStage},
        system::{System, SystemFunction, SystemId, SystemPorts},
        system_builder::SystemBuilder,
        system_param::ParamRegistration,
    };
    use pi_ecs_core::world::World;
    use pi_ecs_types::error::ErrorKind;
    use std::panic::{AssertUnwindSafe, catch_unwind};
    // Seam: 执行器通过 StageSystem::system_mut 借用活动实例，注销空槽不可派发。
    #[test]
    fn configuration_stage_active_slot_borrow_skips_empty_slot() {
        let mut stage = SystemStage::new(StageId(4), ExecutorId(0));
        stage
            .add_system(SystemBuilder::new(|| {}).build(SystemId(11)).unwrap())
            .unwrap();
        assert_eq!(stage.systems[0].system_mut().unwrap().id(), SystemId(11));
        stage.systems[0].system = None;
        assert!(stage.systems[0].system_mut().is_none());
        assert!(
            stage
                .add_system(SystemBuilder::new(|| {}).build(SystemId(11)).unwrap())
                .is_err()
        );
    }

    // Seam: 阶段组装验证，不初始化、不消费函数捕获。
    #[test]
    fn configuration_stage_checks_history_and_active_identity() {
        let mut stage = SystemStage::new(StageId(4), ExecutorId(0));
        stage
            .add_system(SystemBuilder::new(|| {}).build(SystemId(11)).unwrap())
            .unwrap();
        stage
            .add_system(SystemBuilder::new(|| {}).build(SystemId(13)).unwrap())
            .unwrap();
        assert!(stage.validate_configuration().is_ok());
        stage.systems[0].id = SystemId(9);
        assert!(stage.validate_configuration().is_err());
        stage.systems[0].system = None;
        assert!(stage.validate_configuration().is_ok());
        stage.systems[0].id = SystemId(13);
        assert!(stage.validate_configuration().is_err());
    }

    #[test]
    fn auto_registration_commits_only_after_user_hooks_and_never_wraps() {
        struct PortPanic;
        impl SystemFunction<()> for PortPanic {
            type Param = ();

            fn call<'run>(&mut self, _: ()) {}

            fn ports(&self) -> SystemPorts {
                panic!("port hook");
            }
        }
        struct DefaultPanic;
        impl Default for DefaultPanic {
            fn default() -> Self {
                panic!("default hook");
            }
        }

        let mut stage = SystemStage::new(StageId(4), ExecutorId(0));
        stage.next_auto_system_id = Some(0);
        let mut world = World::new().unwrap();
        world.finish_registration().unwrap();
        world
            .schedule_scope(|world| stage.prepare(world).map(drop))
            .unwrap();
        let snapshot = stage.ordering_snapshot.unwrap();
        let ports = catch_unwind(AssertUnwindSafe(|| stage.add_system(PortPanic))).unwrap_err();
        assert_eq!(ports.downcast_ref::<&str>(), Some(&"port hook"));
        let default = catch_unwind(AssertUnwindSafe(|| {
            stage.add_system(|_: Local<'_, DefaultPanic>| {})
        }))
        .unwrap_err();
        assert_eq!(default.downcast_ref::<&str>(), Some(&"default hook"));
        assert!(stage.systems.is_empty());
        assert_eq!(stage.next_auto_system_id, Some(0));
        assert_eq!(stage.ordering_snapshot, Some(snapshot));
        assert!(stage.ordering.is_some());

        assert_eq!(stage.add_system(|| {}).unwrap(), 0);
        assert_eq!(stage.system_id_at(0), Some(SystemId(0)));
        assert_eq!(stage.next_auto_system_id, None);
        assert!(stage.ordering_snapshot.is_none());
        assert!(stage.ordering.is_none());
        world
            .schedule_scope(|world| stage.prepare(world).map(drop))
            .unwrap();
        let snapshot = stage.ordering_snapshot.unwrap();
        let rejected = stage
            .add_system(|_: Local<'_, DefaultPanic>| {})
            .unwrap_err();
        assert_eq!(
            *rejected.error.current_context(),
            ErrorKind::ResourceExhausted
        );
        assert_eq!(stage.next_auto_system_id, None);
        assert_eq!(stage.system_id_at(1), None);
        assert_eq!(stage.ordering_snapshot, Some(snapshot));
        assert!(stage.ordering.is_some());
        stage.unregister(&mut world).unwrap();
        world.close().unwrap();
    }

    #[test]
    fn registration_returns_initialized_instance_without_consuming_its_state() {
        let mut world = World::new().unwrap();
        world.finish_registration().unwrap();
        let mut existing = SystemBuilder::new(|| {}).build(SystemId(11)).unwrap();
        world
            .schedule_scope(|world| {
                world.parameter_registration_scope(|access| {
                    existing.initialize(&mut ParamRegistration::new(access))
                })
            })
            .unwrap();

        let mut stage = SystemStage::new(StageId(4), ExecutorId(0));
        let mut rejected = stage.add_system(existing).unwrap_err();
        assert_eq!(*rejected.error.current_context(), ErrorKind::InvalidState);
        assert_eq!(rejected.value.id(), SystemId(11));
        assert!(!rejected.value.is_uninitialized());
        assert!(stage.systems.is_empty());
        world
            .parameter_unregistration_scope(|access| {
                rejected
                    .value
                    .unregister(&mut ParamRegistration::new(access))
            })
            .unwrap();
        world.close().unwrap();
    }
}

use crate::{
    executor::{Executor, ExecutorId},
    stage::{InstallError, PreparedStage, Stage, StageId, StageSystemBound, SystemStage},
    stage_plan::StagePlan,
    system::{FunctionSystem, System, SystemFunction, SystemId, SystemInputKind, SystemPorts},
    system_builder::SystemBuilder,
    system_param::{ParamRegistration, SystemParam},
};
use pi_ecs_core::world::WorldRef;
use pi_ecs_types::error::{EcsError, ErrorKind, classified_error};

impl<S: StageSystemBound + 'static> super::system_source::Sealed<super::ExistingSystem> for S {
    fn install(self, stage: &mut SystemStage) -> Result<usize, InstallError<Self>> {
        SystemStage::add_system_slot(stage, self, false)
    }
}

impl<F, M> super::system_source::Sealed<super::DefaultSystem<M>> for F
where
    F: SystemFunction<M> + 'static,
    <F::Param as SystemParam>::Config: Default,
    FunctionSystem<F, F::Param, M>: StageSystemBound + 'static,
{
    fn install(self, stage: &mut SystemStage) -> Result<usize, InstallError<Self>> {
        stage.add_auto_system_slot(
            self,
            <F as SystemFunction<M>>::ports,
            |function, id, ports| SystemBuilder::<F, M>::new(function).build_with_ports(id, ports),
        )
    }
}

impl<F, M> super::system_source::Sealed<super::ConfiguredSystem<M>> for SystemBuilder<F, M>
where
    F: SystemFunction<M> + 'static,
    FunctionSystem<F, F::Param, M>: StageSystemBound + 'static,
{
    fn install(self, stage: &mut SystemStage) -> Result<usize, InstallError<Self>> {
        stage.add_auto_system_slot(
            self,
            |builder| <F as SystemFunction<M>>::ports(&builder.function),
            Self::build_with_ports,
        )
    }
}
impl SystemStage {
    pub(super) fn system_id_at_inner(&self, slot: usize) -> Option<SystemId> {
        self.systems.get(slot).map(|entry| entry.id)
    }

    pub(super) fn set_write_policy_inner(&mut self, policy: crate::stage::StageWritePolicy) {
        if self.write_policy != policy {
            self.write_policy = policy;
            self.ordering_snapshot = None;
            self.ordering = None;
        }
    }

    pub(crate) fn new_inner(id: StageId, executor: ExecutorId) -> SystemStage {
        SystemStage {
            id,
            executor,
            write_policy: crate::stage::StageWritePolicy::default(),
            systems: Vec::new(),
            next_auto_system_id: Some(u64::MAX),
            entry_flow: None,
            graph: None,
            composition: Default::default(),
            ordering_snapshot: None,
            ordering: None,
        }
    }
}
impl SystemStage {
    pub(super) fn set_entry_flow_inner(
        &mut self,
        flow: crate::inter_frame::SystemFlow,
    ) -> Result<(), crate::stage::StageFlowInstallError> {
        if self.entry_flow.is_some() {
            return Err(crate::stage::StageFlowInstallError {
                flow,
                error: pi_ecs_types::error::classified_error(
                    pi_ecs_types::error::ErrorKind::AlreadyExists,
                    "阶段已安装入口图",
                ),
            });
        }
        if let Err(error) = flow.validate_stage_install() {
            return Err(crate::stage::StageFlowInstallError { flow, error });
        }
        self.entry_flow = Some(flow);
        Ok(())
    }
}
impl SystemStage {
    pub(super) fn validate_install_inner(&self) -> Result<(), EcsError> {
        self.validate_configuration_inner()?;
        if let Some(graph) = &self.graph {
            crate::stage::Stage::validate_install(graph)?;
        }
        if self
            .systems
            .iter()
            .filter_map(|slot| slot.system.as_ref())
            .any(|system| !system.is_uninitialized())
        {
            return Err(pi_ecs_types::error::classified_error(
                pi_ecs_types::error::ErrorKind::InvalidState,
                "阶段包含已初始化或已消费配置的活动系统",
            ));
        }
        if let Some(flow) = &self.entry_flow {
            flow.validate_stage_install()?;
        }
        Ok(())
    }
    pub(super) fn add_system_inner<S: crate::stage::StageSystemSource<M>, M>(
        stage: &mut SystemStage,
        system: S,
    ) -> Result<usize, crate::stage::InstallError<S>> {
        system.install(stage)
    }

    pub(crate) fn add_system_slot<S: StageSystemBound + 'static>(
        stage: &mut SystemStage,
        system: S,
        condition: bool,
    ) -> Result<usize, InstallError<S>> {
        if let Err(error) = stage.check_slot_mode() {
            return Err(InstallError {
                error,
                value: system,
            });
        }
        if !system.is_uninitialized() {
            return Err(InstallError {
                value: system,
                error: classified_error(ErrorKind::InvalidState, "只接管未初始化系统"),
            });
        }
        let id = system.id();
        let ports_check = if condition {
            if crate::stage_compose::is_condition(&system) {
                Ok(())
            } else {
                Err(Self::slot_ports_error())
            }
        } else {
            Self::check_ordinary_ports(system.ports())
        };
        if let Err(error) = ports_check {
            return Err(InstallError {
                value: system,
                error,
            });
        }
        if stage.has_system_history(id) {
            return Err(InstallError {
                value: system,
                error: classified_error(ErrorKind::AlreadyExists, "系统历史身份重复"),
            });
        }
        Ok(Self::append_system_slot(stage, id, system))
    }

    fn add_auto_system_slot<S, T: StageSystemBound + 'static>(
        &mut self,
        source: S,
        read_ports: impl FnOnce(&S) -> SystemPorts,
        build: impl FnOnce(S, SystemId, SystemPorts) -> T,
    ) -> Result<usize, InstallError<S>> {
        let preflight = (|| {
            self.check_slot_mode()?;
            let ports = read_ports(&source);
            Self::check_ordinary_ports(ports)?;
            let id = self.auto_system_id_candidate()?;
            Ok((id, ports))
        })();
        let (id, ports) = match preflight {
            Ok(checked) => checked,
            Err(error) => {
                return Err(InstallError {
                    value: source,
                    error,
                });
            }
        };
        // 默认配置可能展开；构建完成之前不改阶段，也不推进编号。
        let system = build(source, id, ports);
        let slot = Self::append_system_slot(self, id, system);
        self.next_auto_system_id = id.0.checked_sub(1);
        Ok(slot)
    }

    fn check_slot_mode(&self) -> Result<(), EcsError> {
        if self.graph.is_some() {
            return Err(classified_error(
                ErrorKind::Unsupported,
                "register graph systems through graph_config",
            ));
        }
        Ok(())
    }

    fn check_ordinary_ports(ports: SystemPorts) -> Result<(), EcsError> {
        if ports.requires_flow || ports.output.is_some() || ports.input != SystemInputKind::Unit {
            return Err(Self::slot_ports_error());
        }
        Ok(())
    }

    fn slot_ports_error() -> EcsError {
        classified_error(
            ErrorKind::InvalidInput,
            "带端口的系统须登记到阶段入口图或帧间图",
        )
    }

    fn has_system_history(&self, id: SystemId) -> bool {
        self.systems.iter().any(|slot| slot.id == id)
    }

    fn auto_system_id_candidate(&self) -> Result<SystemId, EcsError> {
        let mut candidate = self.next_auto_system_id;
        while let Some(number) = candidate {
            let id = SystemId(number);
            if !self.has_system_history(id) {
                return Ok(id);
            }
            candidate = number.checked_sub(1);
        }
        Err(classified_error(
            ErrorKind::ResourceExhausted,
            "自动系统编号耗尽",
        ))
    }

    fn append_system_slot<S: StageSystemBound + 'static>(
        stage: &mut SystemStage,
        id: SystemId,
        system: S,
    ) -> usize {
        let index = stage.systems.len();
        stage.systems.push(crate::stage::StageSystem {
            id,
            system: Some(Box::new(system)),
            resolved: Vec::new(),
        });
        stage.ordering = None;
        stage.ordering_snapshot = None;
        index
    }
}
impl<T> crate::stage::InstallError<T> {
    pub(super) fn fmt_install_error(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Debug::fmt(&self.error, f)
    }
}

impl crate::stage::StageSystem {
    pub(crate) fn system_mut_inner(
        system: &mut crate::stage::StageSystem,
    ) -> Option<&mut (dyn crate::system::System + '_)> {
        match system.system.as_mut() {
            Some(instance) => Some(instance.as_mut()),
            None => None,
        }
    }
}
impl SystemStage {
    pub(crate) fn prepare_inner<'s>(
        stage: &'s mut SystemStage,
        mut world: WorldRef<'_>,
    ) -> Result<PreparedStage<'s>, EcsError> {
        {
            world.parameter_registration_scope(|access| {
                let mut registration = ParamRegistration::new(access);
                for slot in &mut stage.systems {
                    if let Some(system) = slot.system.as_mut() {
                        system.initialize(&mut registration)?;
                    }
                }
                Ok(())
            })?;
            world.apply_tracking()?;
            for slot in &mut stage.systems {
                slot.resolved.clear();
                if let Some(system) = slot.system.as_mut() {
                    slot.resolved = system.prepare(&mut *world)?;
                }
            }
            let cell = pi_ecs_core::unsafe_world_cell::UnsafeWorldCell::from_ref(&mut *world);
            let (epoch, count) = cell.archetype_revision();
            let snapshot = (cell.world_binding(), epoch, count);
            if stage.ordering_snapshot != Some(snapshot) || stage.ordering.is_none() {
                let active: Vec<_> = stage
                    .systems
                    .iter()
                    .enumerate()
                    .filter_map(|(index, slot)| {
                        slot.system.as_deref().map(|system| (index, system))
                    })
                    .collect();
                let trees = active
                    .iter()
                    .map(|(_, system)| system.access_tree())
                    .collect::<Result<Vec<_>, _>>()?;
                let logical = StagePlan::ordering_archetypes(world, &trees)?;
                let access = active
                    .iter()
                    .map(|(_, system)| system.ordering_access(&logical))
                    .collect::<Result<Vec<_>, _>>()?;
                let slots: Vec<_> = active.iter().map(|(index, _)| *index).collect();
                stage.ordering = Some(StagePlan::build_ordering_with_policy(
                    &logical,
                    &access,
                    &slots,
                    stage.write_policy,
                ));
                stage.ordering_snapshot = Some(snapshot);
            }
            Ok(PreparedStage { stage })
        }
    }
}

impl SystemStage {
    pub(crate) fn run_inner(
        stage: &mut SystemStage,
        world: WorldRef<'_>,
        executor: &mut Executor,
    ) -> Result<(), EcsError> {
        if let Some(flow) = &mut stage.entry_flow {
            flow.run_stage_entry(&mut *world)?;
        }
        if !stage.composition.is_empty() {
            crate::stage_compose::run(stage, world)?;
            // SAFETY: the parent schedule owns Running and synchronous dispatch has returned.
            return unsafe { world.flush_destruction_in_run() };
        }
        {
            let mut prepared = stage.prepare(&mut *world)?;
            executor.execute(&mut *world, &mut prepared)?;
        }
        // SAFETY: the root schedule still owns Running; no stage task or parameter remains live.
        unsafe { world.flush_destruction_in_run() }
    }
}

impl crate::stage::SystemStage {
    pub(super) fn unregister_system_inner(
        &mut self,
        id: crate::system::SystemId,
        world: &mut pi_ecs_core::world::World,
    ) -> Result<(), EcsError> {
        let (index, slot) = self
            .systems
            .iter_mut()
            .enumerate()
            .find(|(_, slot)| slot.id == id)
            .ok_or_else(|| {
                pi_ecs_types::error::classified_error(
                    pi_ecs_types::error::ErrorKind::NotFound,
                    "系统身份未登记",
                )
            })?;
        if self.composition.references(index) {
            return Err(pi_ecs_types::error::classified_error(
                pi_ecs_types::error::ErrorKind::Conflict,
                "System is referenced by stage composition",
            ));
        }
        world.parameter_unregistration_scope(|access| {
            let Some(system) = slot.system.as_mut() else { return Ok(()); };
            let ordering = self.ordering.take();
            let snapshot = self.ordering_snapshot.take();
            let result = system.unregister(&mut ParamRegistration::new(access));
            if matches!(&result, Err(error) if crate::system::SystemRunContext::is_foreign_unregistration(error)) {
                self.ordering = ordering;
                self.ordering_snapshot = snapshot;
                return result;
            }
            slot.resolved.clear();
            drop(slot.system.take());
            result
        })
    }
    pub(super) fn unregister_inner(
        &mut self,
        _world: &mut pi_ecs_core::world::World,
    ) -> Result<(), pi_ecs_types::error::EcsError> {
        let mut first = self
            .entry_flow
            .as_mut()
            .and_then(|flow| flow.close(_world).err());
        if self
            .entry_flow
            .as_ref()
            .is_some_and(crate::inter_frame::SystemFlow::is_closed)
        {
            self.entry_flow = None;
        }
        if let Some(graph) = &mut self.graph {
            if let Err(error) = crate::stage::Stage::release_world(
                graph,
                &mut crate::stage::StageTeardown { world: _world },
            ) {
                first.get_or_insert(error);
            }
        }
        _world.parameter_unregistration_scope(|access| {
            let mut registration = ParamRegistration::new(access);
            self.ordering = None;
            self.ordering_snapshot = None;
            let mut first = first;
            let mut all_released = true;
            for slot in &mut self.systems {
                if let Some(system) = slot.system.as_mut() {
                    let result = system.unregister(&mut registration);
                    if !matches!(&result, Err(error) if crate::system::SystemRunContext::is_foreign_unregistration(error)) {
                        slot.resolved.clear();
                        drop(slot.system.take());
                    } else {
                        all_released = false;
                    }
                    if let Err(error) = result {
                        if first.is_none() {
                            first = Some(error);
                        }
                    }
                }
            }
            if all_released { self.composition = Default::default(); }
            first.map_or(Ok(()), Err)
        })
    }
}

impl crate::stage::SystemStage {
    pub(super) fn validate_configuration_inner(&self) -> Result<(), pi_ecs_types::error::EcsError> {
        if !self.composition.is_empty()
            || self.systems.iter().any(|slot| {
                slot.system
                    .as_ref()
                    .is_some_and(|s| crate::stage_compose::is_condition(s.as_ref()))
            })
        {
            if self.graph.is_some() {
                return Err(pi_ecs_types::error::classified_error(
                    pi_ecs_types::error::ErrorKind::InvalidInput,
                    "legacy graph and composition cannot be combined",
                ));
            }
            crate::stage_compose::validate(self)?;
        }
        if let Some(graph) = &self.graph {
            crate::stage::Stage::validate_configuration(graph)?;
        }
        if let Some(flow) = &self.entry_flow {
            flow.validate_configuration(true)?;
        }
        let mut identities = std::collections::HashSet::new();
        for slot in &self.systems {
            if !identities.insert(slot.id) {
                return Err(pi_ecs_types::error::classified_error(
                    pi_ecs_types::error::ErrorKind::AlreadyExists,
                    "阶段系统历史身份重复",
                ));
            }
            if slot
                .system
                .as_ref()
                .is_some_and(|system| system.id() != slot.id)
            {
                return Err(pi_ecs_types::error::classified_error(
                    pi_ecs_types::error::ErrorKind::InvalidState,
                    "活动系统身份与槽身份不一致",
                ));
            }
        }
        Ok(())
    }
}

impl super::StageRun<'_> {
    pub(super) fn run_system_dispatch_inner(
        &mut self,
        system: &mut dyn System,
        input: crate::system::SystemInput<'_>,
    ) -> Result<Option<Box<dyn std::any::Any>>, EcsError> {
        crate::behavior::run_system(system, self.world, input)
    }
}

impl SystemStage {
    pub(super) fn run_dispatch_inner(
        &mut self,
        cx: &mut super::StageRun<'_>,
    ) -> Result<(), EcsError> {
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

    pub(super) fn in_group_dispatch_inner(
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

    pub(super) fn new_graph_dispatch_inner(id: StageId, executor: ExecutorId) -> Self {
        let mut stage = Self::new(id, executor);
        stage.graph = Some(crate::behavior::GraphStage::new(id, executor));
        stage
    }
}
