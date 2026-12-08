//! 应用显式推进的模拟时间。节拍单位由应用定义，不读取墙钟或 ECS 变化时钟。

mod clock;

pub use clock::{SimClock, SimDuration, SimInstant};
pub use pi_cancel_timer::Timer;
pub use pi_slot_wheel::TimerKey;
