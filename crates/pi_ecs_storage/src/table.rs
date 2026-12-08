//! 预设布局与全局物理 Table；布局元信息与行列数据均不再按分区复制。
#[path = "table_inner.rs"]
mod table_inner;
use crate::column::Column;
use pi_ecs_types::component::ComponentId;
use pi_ecs_types::entity::{Entity, TableId};
/// 一个 Table 中的列序号；相同 TableId 使用同一列顺序。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ColumnId(
    /// 从零开始的列序号，必须在对应 Table 的 columns 范围内。
    pub u32,
);
/// 固定 Table 布局，由显式登记生成；只包含允许列存储的组件。
/// columns 按 ComponentId 升序且无重复。
#[derive(Clone)]
pub struct TableLayout {
    /// 各分区共用的布局编号；空 Table 固定为零。
    pub(crate) id: TableId,
    /// 确定的列顺序，列号等于其下标；不含显式独立存储组件。
    pub(crate) columns: std::sync::Arc<[ComponentId]>,
}
impl TableLayout {
    /// id 须为本 World 的 Table 编号，columns 已由 core 校验允许入表且升序无重复。
    /// 本入口只建立物理布局，不登记组件或选择原型；失败不改变调用方注册表。
    pub fn new(
        id: TableId,
        columns: Box<[ComponentId]>,
    ) -> Result<Self, pi_ecs_types::error::EcsError> {
        Self::layout_new_inner(id, columns)
    }
    /// 返回所属 World 的基础布局编号，不授予修改权限。
    pub fn id(&self) -> TableId {
        Self::layout_id_inner(self)
    }
    /// 返回固定列顺序，调用者不能借此修改布局或推导组件权限。
    pub fn columns(&self) -> &[ComponentId] {
        Self::layout_columns_inner(self)
    }
}
/// Table 内物理行号，32位编码入 EntityLocation，完整容量与长度计数边界须一致。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct TableRow(
    /// 从零开始的物理行；未 settle 的洞同样占行号容量。
    pub(crate) u32,
);
/// One physical Table owns its shared rows and all of its archetypes.
pub struct Table {
    /// # 用途
    /// 与共享物理列对应的固定布局。
    pub(crate) layout: TableLayout,
    /// # 用途
    /// Table 拥有的共享物理行和列。
    pub(crate) rows: crate::entity_columns::EntityColumns,
    /// # 用途
    /// 属于此 Table 的原型；首项为基础原型。
    pub(crate) variants: pi_append_vec::AppendVec<crate::archetype::Archetype>,
}
impl Table {
    /// # 用途
    /// 返回包含尚未发布的预备行数；独占维护时用于检查收束。
    pub(crate) fn pending_rows(&mut self) -> usize {
        self.rows
            .pending_rows
            .get_mut()
            .expect("Table 行队列已损坏")
            .len()
    }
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

impl Table {
    /// # 用途
    /// 借用固定列布局，不访问物理数据。
    pub fn layout(&self) -> &TableLayout {
        &self.layout
    }

    /// # 用途
    /// 返回已发布前缀的行数，包含尚未整理的退休行。
    pub fn published_rows(&self) -> usize {
        self.rows.members.len()
    }

    /// # 用途
    /// 从给定行起遍历已发布成员；已退休行返回 None。
    pub fn entities_from(&self, row: usize) -> impl Iterator<Item = Option<Entity>> + '_ {
        self.entities_from_inner(row)
    }
}
impl Table {
    /// 认领一个空行并准备所有列槽；只允许独占维护。
    /// u32 认领/发布计数表示尾后界；u32::MAX 保留为耗尽尾界，不分配该编号行。
    /// checked 容量检查先于任何槽修改，耗尽返回 ResourceExhausted，计数永久不回绕。
    /// 各列准备普通 Err 不推进认领计数，已准备空容量可保留；不构造或析构业务值。
    pub fn claim_row(&mut self) -> Result<TableRow, pi_ecs_types::error::EcsError> {
        Self::claim_row_inner(self, None)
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
        self.rows.columns.len()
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
