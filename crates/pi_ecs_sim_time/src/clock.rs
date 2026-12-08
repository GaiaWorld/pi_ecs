//! 模拟节拍的数值类型与时钟契约。
#[path = "clock_inner.rs"]
mod clock_inner;

/// # 用途
/// 同一模拟时间原点下的绝对节拍，可用作定时截止点。
#[derive(Clone, Copy, Debug, Default, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct SimInstant(
    /// # 用途
    /// 相对于应用选定原点的绝对节拍数。
    u64,
);

impl SimInstant {
    /// # 用途
    /// 从应用定义的绝对节拍 ticks 恢复或建立时刻。
    pub const fn from_ticks(ticks: u64) -> Self {
        Self::from_ticks_inner(ticks)
    }

    /// # 用途
    /// 将绝对节拍传给使用同一原点和单位的 Timer。
    pub const fn ticks(self) -> u64 {
        self.0
    }

    /// # 用途
    /// 从此时刻向后推进 duration，超出节拍范围时返回 None。
    pub const fn checked_add(self, duration: SimDuration) -> Option<Self> {
        self.checked_add_inner(duration)
    }
}

/// # 用途
/// 用节拍表示可累加的非负模拟时长。
#[derive(Clone, Copy, Debug, Default, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct SimDuration(
    /// # 用途
    /// 时长包含的节拍数，采用应用选定的节拍单位。
    u64,
);

impl SimDuration {
    /// # 用途
    /// 从节拍数 ticks 构造时长。
    pub const fn from_ticks(ticks: u64) -> Self {
        Self::from_ticks_inner(ticks)
    }

    /// # 用途
    /// 取得时长包含的节拍数。
    pub const fn ticks(self) -> u64 {
        self.0
    }

    /// # 用途
    /// 加上另一段时长 other；超出范围时返回 None。
    pub const fn checked_add(self, other: Self) -> Option<Self> {
        self.checked_add_inner(other)
    }
}

/// # 用途
/// 应用拥有的模拟时钟；默认从零开始，不随帧推隐式变化。
#[derive(Debug, Default)]
pub struct SimClock {
    /// # 用途
    /// 只有显式推进成功才更新的当前时刻。
    now: SimInstant,
}

impl SimClock {
    /// # 用途
    /// 以 now 为当前时刻建立时钟，例如从已有节拍恢复。
    pub const fn new(now: SimInstant) -> Self {
        Self::new_inner(now)
    }

    /// # 用途
    /// 读取当前模拟时刻。
    pub const fn now(&self) -> SimInstant {
        self.now
    }

    /// # 用途
    /// 累加时长 duration 并返回新时刻；溢出时返回 None，保留原时刻。
    pub fn advance_by(&mut self, duration: SimDuration) -> Option<SimInstant> {
        self.advance_by_inner(duration)
    }
}
