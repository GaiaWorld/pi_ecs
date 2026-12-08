//! 调度配对芯；不调用其他芯。
#[cfg(test)]
mod configuration_tests {
    use crate::{
        executor::{ExecutionMode, Executor},
        schedule::Schedule,
        stage::{StageId, SystemStage},
        system::SystemId,
        system_builder::SystemBuilder,
    };

    // Seam: Schedule 只读组装验证，失败不消费未初始化系统的捕获。
    #[test]
    fn configuration_schedule_rejects_invalid_bindings_without_consuming_systems() {
        let mut schedule = Schedule::new();
        assert!(schedule.validate_configuration().is_ok());
        let executor = schedule
            .add_executor(Executor::new(ExecutionMode::Serial).unwrap())
            .unwrap();
        let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let capture = calls.clone();
        let mut stage = SystemStage::new(StageId(19), executor);
        stage
            .add_system(
                SystemBuilder::new(move || {
                    capture.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                })
                .build(SystemId(7))
                .unwrap(),
            )
            .unwrap();
        schedule.add_stage(stage).unwrap();
        assert!(schedule.validate_configuration().is_ok());
        schedule.stages[0].executor = Some(crate::executor::ExecutorId(9));
        assert!(schedule.validate_configuration().is_err());
        schedule.stages[0].executor = Some(executor);
        schedule.stages.push(crate::schedule::StageSlot {
            id: StageId(19),
            executor: Some(executor),
            stage: Box::new(SystemStage::new(StageId(19), executor)),
            removing: false,
            world: None,
        });
        assert!(schedule.validate_configuration().is_err());
        schedule.stages.pop();
        assert!(schedule.validate_configuration().is_ok());
        assert_eq!(std::sync::Arc::strong_count(&calls), 2);
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 0);
        drop(schedule);
        assert_eq!(std::sync::Arc::strong_count(&calls), 1);
    }

    #[test]
    fn configuration_schedule_rejects_parallel_before_world_access() {
        let mut schedule = Schedule::new();
        schedule.executors.push(Executor {
            mode: ExecutionMode::Parallel,
        });
        assert!(schedule.validate_configuration().is_err());
    }

    #[test]
    fn rc_schedule_runs_serial_stages_in_order_on_every_run() {
        use pi_ecs_core::world::World;
        use std::{cell::RefCell, rc::Rc};

        let calls = Rc::new(RefCell::new(Vec::new()));
        let mut schedule = Schedule::new();
        let executor = schedule
            .add_executor(Executor::new(ExecutionMode::Serial).unwrap())
            .unwrap();
        for (stage_id, system_ids) in [(7, [3, 1]), (2, [4, 0])] {
            let mut stage = SystemStage::new(StageId(stage_id), executor);
            for system_id in system_ids {
                let calls = calls.clone();
                stage
                    .add_system(
                        SystemBuilder::new(move || calls.borrow_mut().push(system_id))
                            .build(SystemId(system_id))
                            .unwrap(),
                    )
                    .unwrap();
            }
            schedule.add_stage(stage).unwrap();
        }
        let mut world = World::new().unwrap();
        world.finish_registration().unwrap();
        let first_tick = world.read_change_tick().get();
        schedule.run(&mut world).unwrap();
        schedule.run(&mut world).unwrap();
        assert_eq!(&*calls.borrow(), &[3, 1, 4, 0, 3, 1, 4, 0]);
        assert_eq!(world.read_change_tick().get(), first_tick + 8);
        schedule.unregister(&mut world).unwrap();
        world.close().unwrap();
    }

    // Seam: 宿主按稳定阶段身份借用配置，缺失不创建阶段。
    #[test]
    fn configuration_stage_lookup_preserves_registration_order() {
        let mut schedule = Schedule::new();
        let executor = schedule
            .add_executor(Executor::new(ExecutionMode::Serial).unwrap())
            .unwrap();
        schedule
            .add_stage(SystemStage::new(StageId(19), executor))
            .unwrap();
        schedule
            .add_stage(SystemStage::new(StageId(3), executor))
            .unwrap();
        assert!(schedule.stage_mut(StageId(0)).is_err());
        let mut stage = schedule.stage_mut(StageId(3)).unwrap();
        assert_eq!(
            stage
                .add_system(SystemBuilder::new(|| {}).build(SystemId(7)).unwrap())
                .unwrap(),
            0
        );
        assert!(
            stage
                .add_system(SystemBuilder::new(|| {}).build(SystemId(7)).unwrap())
                .is_err()
        );
        assert!(
            schedule
                .stage_mut(StageId(19))
                .unwrap()
                .add_system(SystemBuilder::new(|| {}).build(SystemId(7)).unwrap())
                .is_ok()
        );
    }
}

impl crate::schedule::Schedule {
    pub(super) fn configuration_inner(&mut self) -> crate::schedule::ScheduleConfig<'_> {
        crate::schedule::ScheduleConfig { schedule: self }
    }
    pub(super) fn stage_mut_inner(
        &mut self,
        _id: crate::stage::StageId,
    ) -> Result<crate::schedule::StageConfig<'_>, pi_ecs_types::error::EcsError> {
        let stage = self
            .stages
            .iter_mut()
            .find(|stage| stage.id == _id && !stage.removing)
            .ok_or_else(|| {
                pi_ecs_types::error::classified_error(
                    pi_ecs_types::error::ErrorKind::NotFound,
                    "阶段身份未登记",
                )
            })?;
        stage
            .system_stage_mut()
            .map(|stage| crate::schedule::StageConfig { stage })
            .ok_or_else(|| {
                pi_ecs_types::error::classified_error(
                    pi_ecs_types::error::ErrorKind::Unsupported,
                    "the stage does not expose ordinary SystemStage configuration",
                )
            })
    }
}
impl crate::schedule::Schedule {
    pub(super) fn unregister_inner(
        &mut self,
        _world: &mut pi_ecs_core::world::World,
    ) -> Result<(), pi_ecs_types::error::EcsError> {
        let world_id =
            _world.parameter_unregistration_scope(|access| Ok(access.world_binding()))?;
        let mut first = None;
        for stage in &mut self.stages {
            if stage.world.is_some_and(|owner| owner != world_id) {
                first.get_or_insert_with(|| {
                    pi_ecs_types::error::classified_error(
                        pi_ecs_types::error::ErrorKind::InvalidInput,
                        "stage belongs to another World",
                    )
                });
                continue;
            }
            if let Err(error) = stage
                .stage
                .release_world(&mut crate::stage::StageTeardown { world: _world })
            {
                if first.is_none() {
                    first = Some(error);
                }
            }
        }
        first.map_or(Ok(()), Err)
    }
}
impl Schedule {
    pub(crate) fn add_executor_inner(
        schedule: &mut Schedule,
        executor: crate::executor::Executor,
    ) -> Result<crate::executor::ExecutorId, EcsError> {
        let id = crate::executor::ExecutorId(schedule.executors.len());
        schedule.executors.push(executor);
        Ok(id)
    }
}
impl Schedule {
    pub(super) fn remove_stage_inner(
        &mut self,
        id: crate::stage::StageId,
        world: &mut pi_ecs_core::world::World,
    ) -> Result<Box<dyn crate::stage::Stage>, EcsError> {
        let index = self
            .stages
            .iter()
            .position(|slot| slot.id == id)
            .ok_or_else(|| {
                pi_ecs_types::error::classified_error(
                    pi_ecs_types::error::ErrorKind::NotFound,
                    "stage is not installed",
                )
            })?;
        let world_id = world.parameter_unregistration_scope(|access| Ok(access.world_binding()))?;
        let slot = &mut self.stages[index];
        if slot.world.is_some_and(|id| id != world_id) {
            return Err(pi_ecs_types::error::classified_error(
                pi_ecs_types::error::ErrorKind::InvalidInput,
                "stage belongs to another World",
            ));
        }
        slot.removing = true;
        slot.stage
            .release_world(&mut crate::stage::StageTeardown { world })?;
        Ok(self.stages.remove(index).stage)
    }

    pub(super) fn validate_install_inner(&self) -> Result<(), EcsError> {
        self.validate_configuration()?;
        for stage in &self.stages {
            if stage.removing {
                return Err(pi_ecs_types::error::classified_error(
                    pi_ecs_types::error::ErrorKind::InvalidState,
                    "stage removal has not completed",
                ));
            }
            stage.stage.validate_install()?;
        }
        Ok(())
    }
    pub(super) fn unregister_system_inner(
        &mut self,
        stage: crate::stage::StageId,
        id: crate::system::SystemId,
        world: &mut pi_ecs_core::world::World,
    ) -> Result<(), EcsError> {
        self.stage_mut_inner(stage)?
            .stage
            .unregister_system(id, world)
    }
    pub(crate) fn add_stage_inner<S: crate::stage::Stage + 'static>(
        &mut self,
        id: crate::stage::StageId,
        executor: Option<crate::executor::ExecutorId>,
        stage: S,
    ) -> Result<(), crate::stage::InstallError<S>> {
        use crate::stage::InstallError;
        if let Err(error) = stage.validate_install() {
            return Err(InstallError {
                value: stage,
                error,
            });
        }
        if self.stages.iter().any(|slot| slot.id == id) {
            return Err(InstallError {
                value: stage,
                error: pi_ecs_types::error::classified_error(
                    pi_ecs_types::error::ErrorKind::AlreadyExists,
                    "阶段身份重复",
                ),
            });
        }
        if executor.is_some_and(|id| id.0 >= self.executors.len()) {
            return Err(InstallError {
                value: stage,
                error: pi_ecs_types::error::classified_error(
                    pi_ecs_types::error::ErrorKind::NotFound,
                    "阶段引用了不存在的执行器",
                ),
            });
        }
        self.stages.push(crate::schedule::StageSlot {
            id,
            executor,
            stage: Box::new(stage),
            removing: false,
            world: None,
        });
        Ok(())
    }
}
use crate::schedule::Schedule;
use pi_ecs_core::world::WorldRef;
use pi_ecs_types::error::EcsError;
impl Schedule {
    pub(crate) fn new_inner() -> Schedule {
        Schedule {
            stages: Vec::new(),
            executors: Vec::new(),
        }
    }
}
impl Schedule {
    pub(crate) fn run_inner(schedule: &mut Schedule, world: WorldRef<'_>) -> Result<(), EcsError> {
        schedule.validate_configuration()?;
        world.schedule_scope(|world| {
            let world_id =
                world.parameter_registration_scope(|access| Ok(access.world_binding()))?;
            for stage in &mut schedule.stages {
                if !stage.removing {
                    stage.run_in(world_id, &mut *world, &mut schedule.executors)?;
                }
            }
            Ok(())
        })
    }
}

#[cfg(test)]
#[test]
fn rc_schedule_runs_ordinary_system_with_an_empty_entry_flow() {
    use crate::{
        executor::{ExecutionMode, Executor},
        inter_frame::SystemFlow,
        stage::{StageId, SystemStage},
        system::SystemId,
        system_builder::SystemBuilder,
    };
    use std::{cell::Cell, rc::Rc};

    let mut world = pi_ecs_core::world::World::new().unwrap();
    world.finish_registration().unwrap();
    let mut schedule = Schedule::new();
    let executor = schedule
        .add_executor(Executor::new(ExecutionMode::Serial).unwrap())
        .unwrap();
    let mut stage = SystemStage::new(StageId(0), executor);
    assert!(stage.set_entry_flow(SystemFlow::new()).is_ok());
    let calls = Rc::new(Cell::new(0));
    let observed = Rc::clone(&calls);
    stage
        .add_system(
            SystemBuilder::new(move || observed.set(observed.get() + 1))
                .build(SystemId(0))
                .unwrap(),
        )
        .unwrap();
    schedule.add_stage(stage).unwrap();

    schedule.run(&mut world).unwrap();
    schedule.run(&mut world).unwrap();
    assert_eq!(calls.get(), 2);
    assert!(!world.is_stopped());
    schedule.unregister(&mut world).unwrap();
    let observed = Rc::clone(&calls);
    schedule
        .stage_mut(StageId(0))
        .unwrap()
        .add_system(
            SystemBuilder::new(move || observed.set(observed.get() + 10))
                .build(SystemId(1))
                .unwrap(),
        )
        .unwrap();
    schedule.run(&mut world).unwrap();
    assert_eq!(calls.get(), 12);
    assert!(!world.is_stopped());
    schedule.unregister(&mut world).unwrap();
    world.close().unwrap();
}

#[cfg(test)]
#[test]
fn rc_schedule_stops_on_invalid_published_slot_and_keeps_original_diagnostic() {
    use crate::{
        executor::{ExecutionMode, Executor},
        stage::{StageId, SystemStage},
        system::SystemId,
        system_builder::SystemBuilder,
    };
    use std::{cell::Cell, rc::Rc};

    let mut world = pi_ecs_core::world::World::new().unwrap();
    world.finish_registration().unwrap();
    let mut schedule = Schedule::new();
    let executor = schedule
        .add_executor(Executor::new(ExecutionMode::Serial).unwrap())
        .unwrap();
    let calls = Rc::new(Cell::new(0));
    for index in 0..2 {
        let mut stage = SystemStage::new(StageId(index), executor);
        let calls = calls.clone();
        stage
            .add_system(
                SystemBuilder::new(move || calls.set(calls.get() + 1))
                    .build(SystemId(0))
                    .unwrap(),
            )
            .unwrap();
        schedule.add_stage(stage).unwrap();
    }
    schedule.run(&mut world).unwrap();
    assert_eq!(calls.get(), 2);
    // 注入已发布而非候选计划故障；布局不变，阶段复用此计划。
    schedule.stages[0]
        .system_stage_mut()
        .unwrap()
        .ordering
        .as_mut()
        .unwrap()
        .waves[0]
        .systems = Box::new([0, usize::MAX]);
    let error = schedule.run(&mut world).unwrap_err();
    assert!(format!("{error:?}").contains("执行计划包含无效系统槽"));
    assert!(world.is_stopped());
    assert_eq!(calls.get(), 2);
    schedule.unregister(&mut world).unwrap();
    world.close().unwrap();
}

impl crate::schedule::Schedule {
    pub(super) fn validate_configuration_inner(&self) -> Result<(), pi_ecs_types::error::EcsError> {
        if self
            .executors
            .iter()
            .any(|executor| matches!(executor.mode, crate::executor::ExecutionMode::Parallel))
        {
            return Err(pi_ecs_types::error::classified_error(
                pi_ecs_types::error::ErrorKind::Unsupported,
                "当前执行器尚不支持并行执行器",
            ));
        }
        let mut identities = std::collections::HashSet::new();
        for stage in &self.stages {
            if !identities.insert(stage.id) {
                return Err(pi_ecs_types::error::classified_error(
                    pi_ecs_types::error::ErrorKind::AlreadyExists,
                    "阶段身份重复",
                ));
            }
            if stage
                .executor
                .is_some_and(|id| id.0 >= self.executors.len())
            {
                return Err(pi_ecs_types::error::classified_error(
                    pi_ecs_types::error::ErrorKind::NotFound,
                    "阶段执行器未登记",
                ));
            }
            if !stage.removing {
                stage.stage.validate_configuration()?;
            }
        }
        Ok(())
    }
}
impl Schedule {
    pub(super) fn run_stages_inner(
        &mut self,
        _world: &mut pi_ecs_core::world::World,
        _stages: &[crate::stage::StageId],
    ) -> Result<(), EcsError> {
        self.validate_configuration()?;
        let indices = _stages
            .iter()
            .map(|id| {
                self.stages
                    .iter()
                    .position(|stage| stage.id == *id && !stage.removing)
                    .ok_or_else(|| {
                        pi_ecs_types::error::classified_error(
                            pi_ecs_types::error::ErrorKind::NotFound,
                            "阶段序列包含未登记身份",
                        )
                    })
            })
            .collect::<Result<Vec<_>, _>>()?;
        _world.schedule_scope(|world| {
            let world_id =
                world.parameter_registration_scope(|access| Ok(access.world_binding()))?;
            for index in indices {
                let stage = &mut self.stages[index];
                stage.run_in(world_id, &mut *world, &mut self.executors)?;
            }
            Ok(())
        })
    }
}

impl crate::schedule::StageSlot {
    fn run_in(
        &mut self,
        world_id: pi_ecs_core::world::WorldBinding,
        world: WorldRef<'_>,
        executors: &mut [crate::executor::Executor],
    ) -> Result<(), EcsError> {
        if self.world.is_some_and(|owner| owner != world_id) {
            return Err(pi_ecs_types::error::classified_error(
                pi_ecs_types::error::ErrorKind::InvalidInput,
                "stage belongs to another World",
            ));
        }
        // A failed first entry may already have completed part of registration.
        self.world = Some(world_id);
        self.stage.run(&mut crate::stage::StageRun {
            world,
            executor: self.executor.map(|id| &mut executors[id.0]),
        })
    }
}

use super::{BehaviorStageConfig, StageSlot};

impl StageSlot {
    pub(super) fn system_stage_mut_config_inner(
        &mut self,
    ) -> Option<&mut crate::stage::SystemStage> {
        (self.stage.as_mut() as &mut dyn std::any::Any).downcast_mut()
    }
}

impl BehaviorStageConfig<'_> {
    pub(super) fn add_wake_config_inner<
        I: IntoIterator<Item = crate::behavior::WakeResult> + 'static,
        S: crate::system::System + 'static,
    >(
        &mut self,
        system: S,
    ) -> Result<crate::behavior::WakeId, crate::stage::InstallError<S>> {
        self.stage.add_wake::<I, S>(system)
    }
}

impl BehaviorStageConfig<'_> {
    pub(super) fn add_action_config_inner<S: crate::system::System + 'static>(
        &mut self,
        system: S,
        wake: Option<crate::behavior::WakeId>,
    ) -> Result<crate::behavior::ActionId, crate::stage::InstallError<S>> {
        self.stage.add_action(system, wake)
    }
}

impl BehaviorStageConfig<'_> {
    pub(super) fn add_template_config_inner(
        &mut self,
        build: impl Fn(
            &mut crate::behavior::TemplateBuilder<'_>,
        ) -> crate::behavior::graph::GraphResult<()>
        + 'static,
    ) -> Result<crate::behavior::TemplateId, EcsError> {
        self.stage.add_template(build)
    }
}

impl Schedule {
    pub(super) fn behavior_stage_mut_config_inner(
        &mut self,
        id: crate::stage::StageId,
    ) -> Result<BehaviorStageConfig<'_>, EcsError> {
        let slot = self
            .stages
            .iter_mut()
            .find(|slot| slot.id == id && !slot.removing)
            .ok_or_else(|| {
                pi_ecs_types::error::classified_error(
                    pi_ecs_types::error::ErrorKind::NotFound,
                    "stage is not installed",
                )
            })?;
        let stage = (slot.stage.as_mut() as &mut dyn std::any::Any)
            .downcast_mut()
            .ok_or_else(|| {
                pi_ecs_types::error::classified_error(
                    pi_ecs_types::error::ErrorKind::Unsupported,
                    "stage is not a BehaviorStage",
                )
            })?;
        Ok(BehaviorStageConfig { stage })
    }
}

impl Schedule {
    pub(super) fn stage_config_inner<S: crate::stage::Stage>(
        &self,
        id: crate::stage::StageId,
    ) -> Option<&S> {
        let slot = self.stages.iter().find(|slot| slot.id == id)?;
        (slot.stage.as_ref() as &dyn std::any::Any).downcast_ref()
    }
}

impl Schedule {
    pub(super) fn add_stage_config_inner<S: crate::stage::StageRegistration>(
        &mut self,
        stage: S,
    ) -> Result<(), crate::stage::InstallError<S>> {
        let (id, executor) = stage.registration();
        self.add_stage_inner(id, executor, stage)
    }
}
