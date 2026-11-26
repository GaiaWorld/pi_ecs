//! 组件通知的共享记录格式。
use crate::{change_detection::ChangeTick, entity::Entity};

/// 组件通知流种类；只有 Removed 保留旧值。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NoticeKind {
    Added,
    Changed,
    Removed,
}

/// 单流内单调递增、不回绕的逻辑序号，不能跨流比较因果。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct NoticeSequence(pub u64);

/// 不含存储行或组件地址的通知头。
#[derive(Clone, Copy)]
pub struct NoticeHeader {
    pub entity: Entity,
    pub tick: ChangeTick,
    pub sequence: NoticeSequence,
}
