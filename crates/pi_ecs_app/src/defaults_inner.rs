//! 在 App 装配期安装默认调度与行为组件。
use super::*;
use crate::app::{AppState, ScheduleLabel};
use pi_ecs_core::component::StoragePolicy;
use pi_ecs_schedule::{
    behavior::{Behavior, BehaviorStage},
    executor::{ExecutionMode, Executor},
    schedule::Schedule,
    stage::{StageId, SystemStage},
};
use pi_ecs_types::error::{EcsError, ErrorKind, classified_error};

impl App {
    pub(super) fn install_default_schedules_inner(&mut self) -> Result<(), EcsError> {
        let startup_label = ScheduleLabel::of::<Startup>();
        let main_label = ScheduleLabel::of::<Main>();
        if !matches!(self.state, AppState::Building) {
            return Err(classified_error(
                ErrorKind::InvalidState,
                "default schedules require a building App",
            ));
        }
        if self
            .schedules
            .iter()
            .any(|(label, _)| *label == startup_label || *label == main_label)
        {
            return Err(classified_error(
                ErrorKind::AlreadyExists,
                "default schedule label already installed",
            ));
        }

        let mut startup = Schedule::new();
        let executor = startup.add_executor(Executor::new(ExecutionMode::Serial)?)?;
        startup
            .add_stage(SystemStage::new(STARTUP, executor))
            .map_err(|error| error.error)?;

        let mut main = Schedule::new();
        let executor = main.add_executor(Executor::new(ExecutionMode::Serial)?)?;
        for id in [PRE_INPUT, INPUT, POST_INPUT] {
            main.add_stage(SystemStage::new(id, executor))
                .map_err(|error| error.error)?;
        }
        main.add_stage(BehaviorStage::new(BEHAVIOR, executor)?)
            .map_err(|error| error.error)?;
        for id in [PRE_UPDATE, UPDATE, POST_UPDATE] {
            main.add_stage(SystemStage::new(id, executor))
                .map_err(|error| error.error)?;
        }
        self.world_mut()?
            .register_component::<Behavior>(StoragePolicy::IndependentOnly)?;
        self.schedules
            .extend([(startup_label, startup), (main_label, main)]);
        Ok(())
    }
}
