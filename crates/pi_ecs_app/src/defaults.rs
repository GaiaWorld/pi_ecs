//! 第三方插件共享的默认调度和阶段挂载点。
use crate::app::{App, AppState, ScheduleLabel};
use pi_ecs_core::component::StoragePolicy;
use pi_ecs_schedule::{
    behavior::{Behavior, BehaviorStage},
    executor::{ExecutionMode, Executor},
    schedule::Schedule,
    stage::{StageId, SystemStage},
};
use pi_ecs_types::error::{classified_error, EcsError, ErrorKind};

/// # 用途
/// 启动调度的标签类型；由宿主显式运行。
pub struct Startup;
/// # 用途
/// 一次主更新的调度标签类型。
pub struct Main;

pub const STARTUP: StageId = StageId(0);
pub const PRE_INPUT: StageId = StageId(0);
pub const INPUT: StageId = StageId(1);
pub const POST_INPUT: StageId = StageId(2);
pub const BEHAVIOR: StageId = StageId(3);
pub const PRE_UPDATE: StageId = StageId(4);
pub const UPDATE: StageId = StageId(5);
pub const POST_UPDATE: StageId = StageId(6);

impl App {
    /// # 用途
    /// 在 Building 时安装默认挂载点；请在依赖这些挂载点的插件之前调用。
    /// 构造空白 App 的原有入口不隐式安装调度。
    pub fn install_default_schedules(&mut self) -> Result<(), EcsError> {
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
