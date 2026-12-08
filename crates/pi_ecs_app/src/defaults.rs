//! 第三方插件共享的默认调度和阶段挂载点。
#[path = "defaults_inner.rs"]
mod defaults_inner;
use crate::app::App;
use pi_ecs_schedule::stage::StageId;
use pi_ecs_types::error::EcsError;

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
        self.install_default_schedules_inner()
    }
}
