//! 结构及变化过滤；元组 AND、Or 为分支 OR，不消费通知。
use crate::{
    archetype::Archetype,
    change_detection::ChangeWindow,
    component::ComponentId,
    query::{QueryFilter, QueryFilterDeclaration},
    query_fetch::{FetchAccess, FetchEntity, FetchScope, FilterFetch},
    world::World,
};
use pi_ecs_types::error::EcsError;
use std::marker::PhantomData;
/// 仅要求存在，不读取 T 值。
pub struct With<T: 'static>(PhantomData<fn() -> T>);
/// 仅要求缺失，不读取 T 值。
pub struct Without<T: 'static>(PhantomData<fn() -> T>);
/// 至少一个分支通过；空分支集合永不匹配，不提升单分支要求为全局要求。
pub struct Or<F>(PhantomData<fn() -> F>);
/// 活组件新增时间在窗口内；启用 added tick，不订阅通知。
pub struct Added<T: 'static>(PhantomData<fn() -> T>);
/// 活组件修改时间在窗口内；启用 changed tick，不能证明写查询互斥。
pub struct Changed<T: 'static>(PhantomData<fn() -> T>);
/// 结构条件树，保持分支供匹配和访问冲突检查使用。
pub enum FilterExpression {
    /// 无条件通过。
    All,
    /// 无条件拒绝，空 OR。
    None,
    /// 要求存在的已登记组件。
    With(ComponentId),
    /// 要求缺失的已登记组件。
    Without(ComponentId),
    /// 所有子项同时满足，顺序与声明一致。
    And(Vec<FilterExpression>),
    /// 任一子项满足，不丢失分支边界。
    Or(Vec<FilterExpression>),
    /// added 状态读取，不以其动态真假证明静态互斥。
    Added(ComponentId),
    /// changed 状态读取，不以其动态真假证明静态互斥。
    Changed(ComponentId),
}
/// 组合长期状态，不含业务值地址；变化读取需求从表达式汇总。
pub struct CompositeFilterState {
    /// 已解析且检查矛盾的结构/变化表达式。
    pub(crate) expression: FilterExpression,
    /// 变化叶子按表达式深度优先声明顺序直接保存字段级容器来源；外层 None 为未绑定。
    /// Missing 表示本原型缺该分支组件（如 OR 的另一分支），叶子判 false；纯结构项为 Some 空数组。
    /// 重复叶子可保存相同裸地址，不创建重复组件引用，不增加写授权。
    pub(crate) tick_storages: Option<Box<[crate::query_data::ComponentStorageBinding]>>,
}
/// 组合本次访问，变化项必须有显式窗口，纯结构项不要求窗口。
pub struct CompositeFilterFetch<'a> {
    /// 按值保留原授权，不借用 prepare 的临时 access 对象，不新增权限。
    pub(crate) access: FetchAccess<'a>,
    /// prepare 从变化叶子的缓存地址绑定视图；与表达式叶子顺序一致，不逐实体查找目录。
    /// 每次 matches 只复制所需 tick，返回前结束全部单槽读取，不保留到写 data fetch。
    pub(crate) ticks: Box<[crate::query_data::ComponentView<'a>]>,
    /// 保留分支表达式，不按原型匹配结果删除其他访问声明。
    pub(crate) expression: FilterExpression,
    /// 系统或宿主窗口，变化分支缺失时绑定报错。
    pub(crate) window: Option<ChangeWindow>,
}
/// # 用途
/// 开放过滤组合的长期状态；S 是按声明顺序排列的子过滤器真实 State 元组。
/// 不擦除为内置表达式，不要求外部状态 Clone/Any/'static；声明逐项调用子项 declare_access。
pub struct FilterTupleState<S> {
    /// 子状态元组，位置与过滤类型及 FetchState 一一对应，不缓存业务引用。
    pub(crate) children: S,
}
/// # 用途
/// 开放组合在一个范围的完整子计划；S 是 Option<子 FetchState> 元组。
/// None 仅代表该子项结构 NotMatched，不能表示未扫描或吞掉错误。
pub struct FilterTupleFetchState<S> {
    /// 按声明位置保存真实计划；AND Ready 时全部 Some，OR Ready 时至少一个 Some。
    /// 所有子项先完成检查：真实 Err 优先；Table 任一 NeedsVariants 则整体 NeedsVariants，
    /// 否则 AND 任一 None 为 NotMatched，OR 全 None 为 NotMatched，不按当前 tick 求结构匹配。
    pub(crate) children: S,
}
/// # 用途
/// 本次开放过滤组合；T 为 Option<子 Fetch> 元组，ANY=true 为 OR，false 为 AND。
/// 各子 fetch 保留原始类型/状态及授权寿命，不把自定义动态 matches 替换为表达式解释。
pub struct FilterTupleFetch<T, const ANY: bool> {
    /// 原顺序的本次访问器；仅绑定 Some 子计划，None 在 OR 判 false。
    /// matches 可按声明顺序短路，但全部声明/tick 需求必须保留；返回前结束所有单槽读取。
    pub(crate) children: T,
}
#[path = "query_filter_inner.rs"]
mod query_filter_inner;
unsafe impl FilterFetch<'_> for CompositeFilterFetch<'_> {
    /// 判断已匹配实体；不修改业务值，纯结构组合返回 true。
    /// # Safety
    /// 目标、授权与表达式属于同 World，相关读取受保护。
    unsafe fn matches(&mut self, entity: &FetchEntity) -> bool {
        Self::matches_inner(self, entity)
    }
}
