//! 不依赖 World 的变化时间、观察窗口与需求定义。
#[path = "change_detection_inner.rs"]
mod change_detection_inner;

/// 四字节回绕变化时间，执行上下文分配，普通搬移和整理保持原时间。
#[repr(transparent)]
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct ChangeTick(
    /// 非零 u32；零保留给未标记的组件。
    pub(crate) std::num::NonZeroU32,
);
impl ChangeTick {
    /// World 的初始刻度；零保留给未标记的组件。
    pub const INITIAL: Self = Self(std::num::NonZeroU32::MIN);
    /// 最大有效观察年龄（不含此边界）。
    pub const MAX_AGE: u32 = 1 << 30;
    /// 最迟隔这么多拍清理一次历史标记。
    pub const MAINTENANCE_INTERVAL: u32 = 1 << 29;

    /// 推进一拍；从 u32::MAX 跳到下一圈的 1。
    pub fn next(self) -> Self {
        self.next_inner()
    }

    /// 以当前刻度为参照，返回跳过零后的年龄；未来值返回 None。
    pub fn age_of(self, previous: Self) -> Option<u32> {
        self.age_inner(previous)
    }

    /// 返回沿回绕时钟向后移动的刻度。
    pub fn before(self, age: u32) -> Self {
        self.before_inner(age)
    }

    /// 返回按非零刻度环计算的距离，不推断方向。
    pub fn wrapping_age(self, previous: Self) -> u32 {
        self.wrapping_age_inner(previous)
    }

    /// 将过期标记保持在有效窗口之外。维护必须在标记可能跨整圈前调用。
    pub fn rebase_expired(self, mark: &mut Self) {
        self.rebase_expired_inner(mark)
    }

    /// 从非零刻度构造。
    pub fn new(value: std::num::NonZeroU32) -> Self {
        Self::new_inner(value)
    }
    /// 返回非零计数值；新旧须按回绕年龄比较。
    pub fn get(self) -> u32 {
        self.get_inner()
    }
}
/// 观察 (last_run, this_run] 内仍在有效年龄内的标记；首次观察覆盖全部有效标记。
/// 成功提交后推进 last_run，跳过不推进；当前系统标记 this_run 后立即可观察。
/// Added/Changed 过滤及资源变化检查共用规则，恢复沿用历史窗口，不制造业务变化。
#[derive(Clone, Copy)]
pub struct ChangeWindow {
    /// 上次成功执行的观察点；None 表示首次无下界，不用零值伪造。
    pub last_run: Option<ChangeTick>,
    /// 本次执行取得的观察点，并发 tick 顺序不替代依赖关系。
    pub this_run: ChangeTick,
}
impl ChangeWindow {
    /// 判断观察下界是否来自本次或更早；调用方必须保证下界距本次观察不到半圈。
    pub fn is_valid(self) -> bool {
        self.last_run
            .is_none_or(|last| self.this_run.age_of(last).is_some())
    }

    /// 判断标记是否处于本窗口；None 是零值，不报告变化。
    pub fn contains(self, value: Option<ChangeTick>) -> bool {
        self.contains_inner(value)
    }
}
/// 每组件汇总的订阅需求，无需求的状态不分配/更新对应 tick 或通知。
#[derive(Clone, Copy, Debug, Default)]
pub struct TrackingDemand {
    /// 活组件 Added 查询需要的状态。
    pub added_tick: bool,
    /// 活组件 Changed 查询需要的状态。
    pub changed_tick: bool,
    /// 需要 Added 通知。
    pub added_notice: bool,
    /// 需要 Changed 通知，不强制开启活值 changed_tick。
    pub changed_notice: bool,
    /// 需要 Removed 旧值通知。
    pub removed_notice: bool,
}
/// 按需求可省略各项；值与其变化元数据一起迁移，不制造变化。
#[derive(Default)]
pub struct ComponentTicks {
    /// 未标记 Added 时为 None，包括未启用追踪。
    pub added: Option<ChangeTick>,
    /// 未标记 Changed 时为 None，包括未启用追踪。
    pub changed: Option<ChangeTick>,
}
/// 写访问可用的 tick 槽；Disabled 表示对应追踪未启用，不写该分支。
/// 槽本身是 Option<ChangeTick>，未标记的活值为 None；标记时写入本次 tick。
pub struct ComponentTicksMut<'a> {
    /// 未启用 Added 追踪时为 None；启用时指向该活值的槽。
    pub added: Option<&'a mut Option<ChangeTick>>,
    /// 未启用 Changed 追踪时为 None；启用时指向该活值的槽。
    pub changed: Option<&'a mut Option<ChangeTick>>,
}
