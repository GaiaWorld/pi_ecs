//! 预设布局与全局物理 Table；布局元信息与行列数据均不再按分区复制。
#[path = "table_inner.rs"]
mod table_inner;
use crate::column::Column;
use pi_ecs_types::component::ComponentId;
use pi_ecs_types::entity::{ArchetypeId, Entity};
/// 一个 Table 中的列序号；相同 ArchetypeId 使用同一列顺序。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ColumnId(
    /// 从零开始的列序号，必须在对应 Table 的 columns 范围内。
    pub u32,
);
/// 固定 Table 布局，由显式登记生成；只包含允许列存储的组件。
/// columns 按 ComponentId 升序且无重复；ArchetypeId 同时为其基础原型编号。
pub struct TableLayout {
    /// 各分区共用的布局编号；空 Table 固定为零。
    pub(crate) id: ArchetypeId,
    /// 确定的列顺序，列号等于其下标；不含显式稀疏组件。
    pub(crate) columns: Box<[ComponentId]>,
}
impl TableLayout {
    /// id 须为本 World 的基础原型（variant=0），columns 已由 core 校验允许入表且升序无重复。
    /// 本入口只建立物理布局，不登记组件或选择原型；失败不改变调用方注册表。
    pub fn new(
        id: ArchetypeId,
        columns: Box<[ComponentId]>,
    ) -> Result<Self, pi_ecs_types::error::EcsError> {
        Self::layout_new_inner(id, columns)
    }
    /// 返回所属 World 的基础布局编号，不授予修改权限。
    pub fn id(&self) -> ArchetypeId {
        Self::layout_id_inner(self)
    }
    /// 返回固定列顺序，调用者不能借此修改布局或推导组件权限。
    pub fn columns(&self) -> &[ComponentId] {
        Self::layout_columns_inner(self)
    }
}
/// Table 内物理行号，32位编码入 EntityLocation，完整容量与长度计数边界须一致。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TableRow(
    /// 从零开始的物理行；未 settle 的洞同样占行号容量。
    pub(crate) u32,
);
/// 行的发布状态；不占用 Entity 的保留位，也不新增 archetype_row。
#[derive(Default)]
pub(crate) enum RowState {
    /// 可被查询访问的完整实体；原型从其 EntityLocation 读取。
    Live(
        /// 包含代际及出生分区位的完整键。
        Entity,
    ),
    /// 查询跳过的无效行；Alter 未发布目标行使用 Entity::null()，查询跳过且发布前不拥有可见身份。
    /// 执行中可暂时隐藏源行，正常执行完成后的退休行不再拥有组件值。
    #[default]
    Retired,
}
/// 退休行记录；只在独占维护期间追加，整理后清空。
pub(crate) struct PendingTableRemovals {
    /// 按退休顺序保存；settle 后清空。
    pub(crate) rows: Vec<TableRow>,
}
/// 行状态仅在独占维护时修改；查询期间冻结。
#[derive(Default)]
pub(crate) struct RowCell(
    /// 行状态；Table 以 &mut 访问，读者不与其并存。
    pub(crate) RowState,
);
/// 全局实际 Table；行数含洞，列顺序与公共 TableLayout 一致。
/// 只有 Live 行允许查询；原型绑定和当前位置必须与本 Table 一致。
pub struct Table {
    /// 全局公共布局编号。
    pub(crate) id: ArchetypeId,
    /// 行标记采用稳定扩展桶；槽默认值由内部工厂初始化为 Retired，不代表业务值存在。
    pub(crate) rows: pi_arr::SegmentedArr<RowCell>,
    /// 每次加一认领唯一物理行；容量检查在认领前，不以该计数作为查询上界。
    pub(crate) claimed_rows: u32,
    /// 连续已完成前缀，每次推进一行；仅访问此界限内的 Live 行。
    /// 不能越过未完成的早期行；执行失败直接 panic，不承诺失败行补发。
    pub(crate) published_rows: u32,
    /// 按布局列序保存的独占列；已发布 Live 行的每列均已初始化。
    /// 列容器位于固定内部可变槽；行增长只改变列内部缓冲，不移动或替换 Column。
    pub(crate) columns: Box<[std::sync::Arc<crate::fixed_slot::FixedSlot<Column>>]>,
    /// 已退休且尚未整理的行，每行至多登记一次；settle 后清空。
    pub(crate) pending_removals: PendingTableRemovals,
    // 调度须等结构维护结束后才交付查询借用；普通增删不填洞。
}
impl TableRow {
    /// 由已校验行号构造；越界调用方负责。
    pub fn new(index: u32) -> Self {
        Self(index)
    }
    /// 返回物理行号；不授予存储访问。
    pub fn index(self) -> u32 {
        self.0
    }
}

/// A contiguous range of published Table row metadata, including retired holes.
pub struct PublishedRowSegment<'a> {
    start: usize,
    rows: &'a [RowCell],
}

impl PublishedRowSegment<'_> {
    /// Outer None is outside this segment; inner None is a retired row.
    pub fn entity_at(&self, row: usize) -> Option<Option<Entity>> {
        self.rows
            .get(row.wrapping_sub(self.start))
            .map(|row| match row.0 {
                RowState::Live(entity) => Some(entity),
                RowState::Retired => None,
            })
    }
}

impl Table {
    /// Bind the remainder of the first contiguous segment at a published row.
    pub fn published_segment_from(&self, row: usize) -> Option<PublishedRowSegment<'_>> {
        let end = self.published_rows as usize;
        if row >= end {
            return None;
        }
        let rows = self
            .rows
            .segments(row..end)
            .next()
            .expect("published row segment missing");
        Some(PublishedRowSegment { start: row, rows })
    }
}
impl Table {
    /// 认领一个空行并准备所有列槽；只允许独占维护。
    /// u32 认领/发布计数表示尾后界；u32::MAX 保留为耗尽尾界，不分配该编号行。
    /// checked 容量检查先于任何槽修改，耗尽返回 ResourceExhausted，计数永久不回绕。
    /// 各列准备普通 Err 不推进认领计数，已准备空容量可保留；不构造或析构业务值。
    pub fn claim_row(&mut self) -> Result<TableRow, pi_ecs_types::error::EcsError> {
        Self::claim_row_inner(self)
    }
    /// 发布已准备好并写入的行；必须按 claimed 顺序连续发布。
    pub fn publish_row(
        &mut self,
        row: TableRow,
        entity: Entity,
    ) -> Result<(), pi_ecs_types::error::EcsError> {
        Self::publish_row_inner(self, row, entity)
    }
    /// 退休已发布行；不立即搬移其他行，settle 再整理。
    pub fn retire_row(&mut self, row: TableRow) {
        Self::retire_row_inner(self, row)
    }
    /// 返回列数量。
    pub fn column_count(&self) -> usize {
        self.columns.len()
    }
    /// layout 属于本 World，columns 为按布局顺序构造的空列。
    /// 调用方已校验编号/单值布局一致；不传 ComponentInfo 或析构能力，不创建业务活行。
    /// 返回独占物理表；准备失败不安装到调用方存储。
    pub fn new(
        layout: &TableLayout,
        columns: Box<[Column]>,
    ) -> Result<Self, pi_ecs_types::error::EcsError> {
        Self::new_inner(layout, columns)
    }
}

impl Table {
    /// # 用途
    /// column 为冻结列号；只交付槽操作，不允许替换列或取出底层 &mut Column，越界 None。
    /// 当前独占 Table 授权排除运行结果；长期缓存必须从固定 UnsafeCell 导出，而非此维护借用。
    pub fn column_mut(&mut self, column: ColumnId) -> Option<crate::column::ColumnMaintenance<'_>> {
        self.column_maintenance_inner(column)
    }
}

impl Table {
    /// # 用途
    /// column 为固定列号；导出 固定句柄 分配体内的非拥有 Column 地址，越界 None，不授予读写权限。
    /// 地址来自 Arc::as_ptr→UnsafeCell::get，非临时 &mut Column；移动 Table 或目录句柄不改变该分配体。
    pub fn column_address(&self, column: ColumnId) -> Option<std::ptr::NonNull<Column>> {
        self.column_address_inner(column)
    }
}
