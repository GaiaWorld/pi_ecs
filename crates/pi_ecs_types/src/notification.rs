//! 组件通知的共享记录格式。
use crate::{change_detection::ChangeTick, entity::Entity};

/// 组件通知流种类；只有 Removed 保留旧值。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NoticeKind {
    /// # 用途
    /// 通知读者实体新增了该组件。
    Added,
    /// # 用途
    /// 通知读者实体已有的该组件被标记为变更。
    Changed,
    /// # 用途
    /// 通知读者实体移除了该组件；此类通知保留移除前的值。
    Removed,
}

/// 单流内单调递增、不回绕的逻辑序号，不能跨流比较因果。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct NoticeSequence(
    /// # 用途
    /// 记录通知在所属流中的逻辑序号，供读者跟踪读取进度。
    pub u64,
);

/// 不含存储行或组件地址的通知头。
#[derive(Clone, Copy)]
pub struct NoticeHeader {
    /// # 用途
    /// 标识通知涉及的实体，保留完整代际，即使该实体已销毁。
    pub entity: Entity,
    /// # 用途
    /// 记录组件新增、变更或移除所对应的变化时钟。
    pub tick: ChangeTick,
    /// # 用途
    /// 标识这条通知在所属流中的顺序，供读者推进游标。
    pub sequence: NoticeSequence,
}
