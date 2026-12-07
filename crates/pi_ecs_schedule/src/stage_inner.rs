//! 阶段配对芯，经执行器壳协作，不调用另一芯。
#[cfg(test)]
mod configuration_tests {
    use crate::{
        executor::ExecutorId,
        stage::{StageId, SystemStage},
        system::SystemId,
        system_builder::SystemBuilder,
    };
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
        assert!(stage
            .add_system(SystemBuilder::new(|| {}).build(SystemId(11)).unwrap())
            .is_err());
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
}

use crate::{
    executor::{Executor, ExecutorId},
    stage::{PreparedStage, StageId, SystemStage},
    stage_plan::StagePlan,
    system_param::ParamRegistration,
};
use pi_ecs_core::world::WorldRef;
use pi_ecs_types::error::EcsError;
impl SystemStage {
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
    pub(crate) fn add_system_inner<S: crate::stage::StageSystemBound + 'static>(
        stage: &mut SystemStage,
        system: S,
    ) -> Result<usize, crate::stage::InstallError<S>> {
        Self::add_system_slot(stage, system, false)
    }

    pub(crate) fn add_system_slot<S: crate::stage::StageSystemBound + 'static>(
        stage: &mut SystemStage,
        system: S,
        condition: bool,
    ) -> Result<usize, crate::stage::InstallError<S>> {
        use crate::stage::InstallError;
        if stage.graph.is_some() {
            return Err(InstallError {
                error: pi_ecs_types::error::classified_error(
                    pi_ecs_types::error::ErrorKind::Unsupported,
                    "register graph systems through graph_config",
                ),
                value: system,
            });
        }
        if !system.is_uninitialized() {
            return Err(InstallError {
                value: system,
                error: pi_ecs_types::error::classified_error(
                    pi_ecs_types::error::ErrorKind::InvalidState,
                    "只接管未初始化系统",
                ),
            });
        }
        let id = system.id();
        let ports = system.ports();
        let ordinary = !(ports.requires_flow
            || ports.output.is_some()
            || ports.input != crate::system::SystemInputKind::Unit);
        if !(if condition {
            crate::stage_compose::is_condition(&system)
        } else {
            ordinary
        }) {
            return Err(InstallError {
                value: system,
                error: pi_ecs_types::error::classified_error(
                    pi_ecs_types::error::ErrorKind::InvalidInput,
                    "带端口的系统须登记到阶段入口图或帧间图",
                ),
            });
        }
        if stage.systems.iter().any(|slot| slot.id == id) {
            return Err(InstallError {
                value: system,
                error: pi_ecs_types::error::classified_error(
                    pi_ecs_types::error::ErrorKind::AlreadyExists,
                    "系统历史身份重复",
                ),
            });
        }
        let index = stage.systems.len();
        stage.systems.push(crate::stage::StageSystem {
            id,
            system: Some(Box::new(system)),
            resolved: Vec::new(),
        });
        stage.ordering = None;
        stage.ordering_snapshot = None;
        Ok(index)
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
