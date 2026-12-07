//! 即时结构迁移。系统 Alter 的查询与游标仅覆盖有效转换源。
#[path = "alter_inner.rs"]
mod alter_inner;
use crate::{
    bundle::{Bundle, SystemBundle},
    component::ComponentId,
    world::{World, WorldRef},
};
use pi_ecs_types::{
    entity::{ArchetypeId, Entity},
    error::EcsError,
};
/// # 用途
/// 固定新增/删除声明与源转换逻辑缓存，不保存组件值或批次请求。
pub struct AlterState {
    /// 严格新增，已登记、无重复。
    pub(crate) added: Box<[ComponentId]>,
    /// 严格删除，已登记、无重复且与 added 不相交。
    pub(crate) removed: Box<[ComponentId]>,
    /// 当前 World 的逻辑计划缓存，不创建目标原型。
    pub(crate) cache: AlterCache,
}
/// # 用途
/// 源到逻辑计划的缓存；不因查询匹配而假定增删合法。
pub(crate) struct AlterCache {
    /// 冻结后确定的潜在相关源 Table 及扫描进度，不能只保留当前已命中的源。
    pub(crate) tables: Box<[crate::archetype_scan::TableScan]>,
    /// 所属唯一 World。
    pub(crate) world_binding: crate::world::WorldBinding,
    /// 生成时布局代次，失配重新计算；不得改变本次成员借用/游标内固定的匹配列表与遍历顺序。
    pub(crate) layout_epoch: u64,
    /// Table/variant 到逻辑计划编号的映射。
    pub(crate) map: crate::plan_map::ArchetypePlanMap,
    /// 只包含严格可转换源；系统扫描与执行共用该源集合。
    pub(crate) plans: Vec<AlterPlan>,
}
/// # 用途
/// 固定增删对应一个源的逻辑计划，不持组件值/物理地址，不以目标存在为前提。
pub(crate) struct AlterPlan {
    /// 已登记的源原型，计划只适用于此源。
    pub(crate) source: ArchetypeId,
    /// # 用途
    /// 已选目标表及登记描述；执行时按表内登记协议解析最终变体编号。
    pub(crate) target: crate::registry::ArchetypePlan,
    /// # 用途
    /// 按源组件排列的搬运映射；目标缺失表示移除。
    pub(crate) transfers: Box<[crate::structural_change::TransferComponent]>,
    /// # 用途
    /// 新增组件的目标槽映射，按组件编号排序；Bundle 写入顺序由输入指定。
    pub(crate) additions: Box<[(ComponentId, crate::archetype::ComponentStorage)]>,
}
impl AlterState {
    /// # 用途
    /// world 已冻结；added/removed 必须已登记、无重复且互不相交，空集合合法。
    /// 失败不改 World，成功绑定声明；不登记目标原型。
    pub fn new(
        world: &World,
        added: &[ComponentId],
        removed: &[ComponentId],
    ) -> Result<Self, EcsError> {
        Self::new_inner(world, added, removed)
    }
    /// # 用途
    /// 为同一 world 的严格可转换源生成逻辑计划，缺目标记 None，不创建 variant/成员存储或推进代次。
    /// 布局替换时全量重建，其余仅检查相关 Table 新增后缀；成功才推进扫描记录。
    /// 失败不提交半缓存、不修改实体；预备计划按严格源生成，系统参数再与 Q/F 相交。
    pub fn prepare(&mut self, world: WorldRef<'_>) -> Result<(), EcsError> {
        self.prepare_inner(world)
    }
    /// # 用途
    /// cell 必须来自当前独占实体作用域；刷新已发布原型，绑定短期转换句柄。
    /// # Safety
    /// 调用方排除值和结构冲突，直到返回的句柄结束。
    pub(crate) unsafe fn bind_in_scope<'a>(
        &'a mut self,
        cell: crate::unsafe_world_cell::UnsafeWorldCell<'a>,
    ) -> Result<Alter<'a>, EcsError> {
        unsafe { self.bind_in_scope_inner(cell) }
    }
}
/// # 用途
/// 受限即时结构修改会话，不保存延迟批次、去重集合或 World 裸指针。
pub struct Alter<'a> {
    /// 可刷新逻辑缓存，实际转换首次创建目标。
    pub(crate) state: &'a mut AlterState,
    /// 统一底层句柄，来源与会话同一 World；每次操作仅短借所需字段，不还原整个 &mut World。
    pub(crate) world: crate::unsafe_world_cell::UnsafeWorldCell<'a>,
    /// 本次写入/通知共用的变化 tick。
    pub(crate) tick: crate::change_detection::ChangeTick,
}
impl Alter<'_> {
    /// # 用途
    /// entity 为当前存活完整键；values 类型精确等于固定 added，直接按值写存储，不经过 EntityValues。
    /// 仅调用时检查 added 全缺、removed 全在；不通过批次 HashSet 拒绝重复，重复调用按当前组合校验。
    /// 首次修改前错误释放尚未移入的值；首次修改后失败标停，局部进度负责唯一清理，不回滚。
    /// 成功返回时 retained/removed/added、位置/成员和通知已完成，源成员留洞，目标仅尾部追加。
    /// 前置要求 strong>0 且位置非 Null；归零待销毁即拒绝，不修改结构/成员或移交输入。
    pub fn alter<I: Bundle>(&mut self, entity: Entity, values: I) -> Result<(), EcsError> {
        /* 设计已确认：校验当前实体/严格增删/类型和来源，按需创建目标并准备槽。
        按值直接写新增，栈上进度保护部分初始化；搬 retained、转交/释放 removed。
        发布位置/成员及通知，源留洞不交换尾成员；不保存请求，不在 Drop 再发布。 */
        self.alter_inner(entity, values)
    }
}
/// 查询式 Alter 的长期状态，参考 pi_world::QueryAlterState 的查询/变更组合，不持 World 裸指针。
/// 同一参数位置独立拥有；初始化解析固定增删集合，prepare 刷新查询和源/目标访问声明。
pub struct QueryAlterState<
    Q: crate::query::QueryData,
    F: crate::query::QueryFilter = crate::query::NoFilter,
> {
    /// 仅 Q/F 的类型状态和匹配缓存，不混入严格增删条件；允许 Option 结果有/无两分支。
    /// 复用表级覆盖路由；点查可省 variant 匹配，但严格增删与目标计划仍依赖实际完整源原型。
    pub(crate) query: crate::query::QueryState<Q, F>,
    /// 固定新增/删除集合与源到最终原型映射；与 query 属于同一 World。
    pub(crate) alteration: AlterState,
    /// 登记时 Add 的展平顺序，供运行输入核对；与 alteration.added 的集合一致。
    pub(crate) added_order: Box<[ComponentId]>,
    /// # 用途
    /// 本次准备的有效源原型；只扫描原型成员，转换目标不会重新进入这个范围。
    pub(crate) sources: Box<[ArchetypeId]>,
}
impl<Q: crate::query::QueryData, F: crate::query::QueryFilter> QueryAlterState<Q, F> {
    /// # 用途
    /// 返回 Q/F 的精确匹配声明和同源的运行权限（含固定增删）。
    /// 只读声明，不交付内部查询状态或运行授权；运行准备使用 RunAccess::refresh_alter。
    pub fn declaration(
        &self,
    ) -> Result<
        (
            crate::query::QueryAccessDeclaration,
            crate::access::AccessDeclaration,
        ),
        EcsError,
    > {
        self.declaration_inner()
    }
}
/// # 用途
/// 即时结构修改系统参数；Q/F 声明可操作源，Add/Remove 静态声明增删集合，() 为空。
/// Add 接收同形 Bundle，包括短借输入；Remove 只查类型清单，从不构造或接收值。
/// 源及对应目标均为结构写，另计 Q 的值权限；宿主 AlterState 仍按编号配置。
pub struct QueryAlter<
    'a,
    Q: crate::query::QueryData,
    F: crate::query::QueryFilter = crate::query::NoFilter,
    Add: SystemBundle<Shape = Add> + 'static = (),
    Remove: Bundle = (),
> {
    /// 仅标记静态增删类型，不拥有值或借用运行输入。
    pub(crate) shape: std::marker::PhantomData<fn() -> (Add, Remove)>,
    /// 本参数长期查询/变更状态的本次独占借用，不克隆计划或缓存组件地址。
    pub(crate) state: &'a mut QueryAlterState<Q, F>,
    /// 复用本次运行授权，覆盖完整源/目标结构写，冲突结果先结束，不重新申请 World 门禁。
    pub(crate) access: crate::access::RunAccess<'a>,
    /// 系统固定观察窗口与统一写 tick；不借临时 context，不逐点查/结构操作重新分配。
    pub(crate) window: crate::change_detection::ChangeWindow,
}
/// # 用途
/// QueryAlter 本次短借游标，保留同一组 Q/F/Add/Remove；结束结果借用后才能前进或修改。
pub struct AlterIter<
    'a,
    'run,
    Q: crate::query::QueryData,
    F: crate::query::QueryFilter = crate::query::NoFilter,
    Add: SystemBundle<Shape = Add> + 'static = (),
    Remove: Bundle = (),
> {
    /// 短借用期为 'a，内部状态/运行授权期为 'run；二者独立，禁止另一游标同时访问同批状态。
    pub(crate) source: &'a mut QueryAlter<'run, Q, F, Add, Remove>,
    /// 最近交出的有效源实体；耗尽后清空，失败不得沿用旧当前项。
    pub(crate) current: Option<Entity>,
    /// 本次有效源原型列表的游标，前进后不回退；不分配每游标列表或成员尾界。
    pub(crate) archetype_cursor: usize,
    /// 当前源原型的下一成员行，先前进再 fetch。
    /// 遇洞跳过，读取当前已发布长度，无起始尾界；结构操作后重新短借元数据，不持旧缓冲引用。
    pub(crate) member_cursor: usize,
    /// # 用途
    /// 当前源原型的过滤和取值器，只保留稳定后端描述；交出的值短借游标。
    pub(crate) fetch: Option<crate::query_fetch::PreparedFetch<'run, Q, F>>,
}
impl<'run, Q, F, Add, Remove> QueryAlter<'run, Q, F, Add, Remove>
where
    Q: crate::query::QueryData,
    F: crate::query::QueryFilter,
    Add: SystemBundle<Shape = Add> + 'static,
    Remove: Bundle,
{
    /// # 用途
    /// entity 须仍存活并且通过有效源检查及 Q/F；短借用返回 Q 结果，内部别名检查不可豁免。
    /// 表级路由可直接定位统一 Q/F 计划，仍核对当前位置与动态过滤；不以全表匹配放行严格增删。
    pub fn get_mut(&mut self, entity: Entity) -> Result<Q::Item<'_, '_>, EcsError> {
        self.query_get_inner(entity)
    }
    /// # 用途
    /// 只产出仍存活并通过 Q/F、待新增全缺、待移除全在的实体。
    /// 迁移目标不再匹配源，本次不靠目标优先排序防止重访；空增删不搬行。
    /// 每项短借当前游标，结果结束后才能前进或修改。
    pub fn iter_mut(&mut self) -> AlterIter<'_, 'run, Q, F, Add, Remove> {
        self.iter_inner()
    }
    /// # 用途
    /// entity 须是本次可转换的活实体并通过 Q/F；values 为 Add 的同形输入，可短借，来源及有序组件清单须一致。
    /// Remove 无运行值；严格增删按当前位置检查，待增全缺、待删全在。
    /// 成功使用 this_run 直接写入并立即发布；空增删不搬移、不发布通知。
    /// 前置拒绝不修改实体；写入后失败沿 Alter::alter 的停止与局部清理。
    pub fn alter<I: SystemBundle<Shape = Add>>(
        &mut self,
        entity: Entity,
        values: I,
    ) -> Result<(), EcsError> {
        self.query_alter_inner(entity, values)
    }
}
impl<Q, F, Add, Remove> AlterIter<'_, '_, Q, F, Add, Remove>
where
    Q: crate::query::QueryData,
    F: crate::query::QueryFilter,
    Add: SystemBundle<Shape = Add> + 'static,
    Remove: Bundle,
{
    /// # 用途
    /// 返回下一项短借用结果；旧结果释放后可 alter 当前实体或继续前进，耗尽为 None。
    /// 首版不实现长寿命 Iterator，避免迭代器同时修改已交出的组件结果。
    pub fn fetch_next(&mut self) -> Option<Q::Item<'_, '_>> {
        self.iter_next_inner()
    }
    /// # 用途
    /// 修改最近成功取出的实体；values 必须为 Add 同形同源的输入，可短借。
    /// 未取项/已耗尽返回错误；重复按当前位置严格校验，须先结束当前结果借用。
    /// 返回前立即发布，不改变本次有效源原型列表。
    pub fn alter<I: SystemBundle<Shape = Add>>(&mut self, values: I) -> Result<(), EcsError> {
        self.iter_alter_inner(values)
    }
}

// 设计已确认：保持无尾界，Alter 整表合并必须另证防重访，不因 QueryTable::Uniform 直接放行。
#[cfg(test)]
mod cursor_lifetime_compile_checks {
    use super::*;
    fn construct<'a, 'run, Q: crate::query::QueryData, F: crate::query::QueryFilter>(
        source: &'a mut QueryAlter<'run, Q, F>,
    ) -> AlterIter<'a, 'run, Q, F> {
        AlterIter {
            source,
            current: None,
            archetype_cursor: 0,
            member_cursor: 0,
            fetch: None,
        }
    }
    fn reuse<'run, Q: crate::query::QueryData, F: crate::query::QueryFilter>(
        source: &mut QueryAlter<'run, Q, F>,
    ) {
        {
            let cursor = construct(source);
            drop(cursor);
        }
        {
            let cursor = construct(source);
            drop(cursor);
        }
    }
}
