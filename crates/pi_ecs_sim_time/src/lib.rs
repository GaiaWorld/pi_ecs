//! 应用显式推进的模拟时间。节拍单位由应用定义，不读取墙钟或 ECS 变化时钟。

pub use pi_cancel_timer::Timer;
pub use pi_slot_wheel::TimerKey;

/// # 用途
/// 同一模拟时间原点下的绝对节拍，可用作定时截止点。
#[derive(Clone, Copy, Debug, Default, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct SimInstant(u64);

impl SimInstant {
    /// # 用途
    /// 从应用定义的绝对节拍恢复或建立时刻。
    pub const fn from_ticks(ticks: u64) -> Self {
        Self(ticks)
    }

    /// # 用途
    /// 将绝对节拍传给使用同一原点和单位的 Timer。
    pub const fn ticks(self) -> u64 {
        self.0
    }

    /// # 用途
    /// 从此时刻向后计算截止点，超出节拍范围时返回 None。
    pub const fn checked_add(self, duration: SimDuration) -> Option<Self> {
        match self.0.checked_add(duration.0) {
            Some(ticks) => Some(Self(ticks)),
            None => None,
        }
    }
}

/// # 用途
/// 用节拍表示可累加的非负模拟时长。
#[derive(Clone, Copy, Debug, Default, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct SimDuration(u64);

impl SimDuration {
    /// # 用途
    /// 构造指定节拍数的时长。
    pub const fn from_ticks(ticks: u64) -> Self {
        Self(ticks)
    }

    /// # 用途
    /// 取得时长包含的节拍数。
    pub const fn ticks(self) -> u64 {
        self.0
    }

    /// # 用途
    /// 累加两段时长，超出范围时返回 None。
    pub const fn checked_add(self, other: Self) -> Option<Self> {
        match self.0.checked_add(other.0) {
            Some(ticks) => Some(Self(ticks)),
            None => None,
        }
    }
}

/// # 用途
/// 应用拥有的模拟时钟；默认从零开始，不随帧推隐式变化。
#[derive(Debug, Default)]
pub struct SimClock {
    now: SimInstant,
}

impl SimClock {
    /// # 用途
    /// 从指定时刻建立时钟，例如为恢复的模拟时间重新建立驱动。
    pub const fn new(now: SimInstant) -> Self {
        Self { now }
    }

    /// # 用途
    /// 读取当前模拟时刻。
    pub const fn now(&self) -> SimInstant {
        self.now
    }

    /// # 用途
    /// 累加一段模拟时长并返回新时刻；溢出时返回 None，保留原时刻。
    pub fn advance_by(&mut self, duration: SimDuration) -> Option<SimInstant> {
        let next = self.now.checked_add(duration)?;
        self.now = next;
        Some(next)
    }
}
