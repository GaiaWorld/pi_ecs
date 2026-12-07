//! Table、原型成员与独立存储值的固定目录；结构操作使用独占维护借用。
//! 两种模式均不在普通增删中夹带填洞压缩。
//! 显式迁移、compact/压缩/恢复等搬移操作必须受相应排他授权约束；地址稳定不延长已删除值寿命。
#[path = "storage_inner.rs"]
mod storage_inner;
use crate::{
    column::Column,
    independent_storage::IndependentStorage,
    table::{Table, TableRow},
};
use pi_ecs_types::component::ComponentId;

/// # 用途
/// 物理成员只读副本，不包含组件值或引用；只能在所属存储解释。
pub struct MemberLocation {
    /// 完整实体身份，不能只用槽索引解释。
    pub entity: pi_ecs_types::entity::Entity,
    /// 成员当前 Table 行，与原型成员行不同。
    pub table_row: TableRow,
}
/// # 用途
/// 一个组件的目标活值 tick 开关；通知订阅不在此结构表达。
pub struct TrackingTarget {
    /// 同源冻结组件编号；应用覆盖该组件全部列及独立存储活槽。
    pub component: ComponentId,
    /// Added 活值 tick 是否启用。
    pub added: bool,
    /// Changed 活值 tick 是否启用。
    pub changed: bool,
}
/// # 用途
/// 整理后交回 core 的最终位置修复记录；不拥有业务值。
pub struct CompactedLocation {
    /// 完整实体身份；core 保留其当前分区不变。
    pub entity: pi_ecs_types::entity::Entity,
    /// 最终完整原型编号，包含所属 Table。
    pub archetype: pi_ecs_types::entity::ArchetypeId,
    /// 最终 Table 物理行。
    pub table_row: TableRow,
    /// 最终原型成员行。
    pub archetype_row: u32,
}
/// 当前 冻结后固定容器位置；长期查询缓存仅指向容器，不指向可增长缓冲。
/// 列和独立后端各自成组连续分配；移动目录句柄不会搬动描述符。
/// 结构操作只临时访问固定槽内容；缓存从固定槽导出，不从临时 &mut 派生。
/// 当前不引入恢复或存储替换能力。
pub struct WorldStorage {
    /// Columns that have allocated a segmented bucket since the last compaction.
    pub(crate) dirty_columns: pi_append_vec::AppendVec<DirtyColumn>,
    /// 按 table 编号寻址的全局物理表。
    tables: Box<[std::cell::UnsafeCell<Table>]>,
    /// 已发布原型数量；读取布局版本无需重借各表。
    archetype_count: std::sync::atomic::AtomicUsize,
    /// 普通组件的全局独立存储后端；不再有分区后备或显式共享之分。
    /// 固定目录不克隆、不解包；缓存不从临时可变引用导出。
    independent: std::sync::Arc<[std::cell::UnsafeCell<IndependentStorage>]>,
    /// 组件编号 → 后端下标加一；空槽只占一个索引的空间。
    independent_indices: Box<[Option<std::num::NonZeroUsize>]>,
}

// SAFETY: ownership transfer moves only handles. Each backend supports Send,
// and ownership transfer excludes live borrowed views.
unsafe impl Send for WorldStorage {}

// SAFETY: shared backend access follows the per-component access contract.
// Append authority grants only new slots; maintenance excludes accesses to
// each descriptor it mutably borrows.
unsafe impl Sync for WorldStorage {}

pub(crate) type DirtyRegistration<'a> = (&'a pi_append_vec::AppendVec<DirtyColumn>, DirtyColumn);

#[derive(Clone, Copy)]
pub(crate) struct DirtyColumn {
    pub(crate) archetype: pi_ecs_types::entity::ArchetypeId,
    pub(crate) column: crate::table::ColumnId,
}
/// Restricted structural writes into a stable storage directory.
pub struct StructuralStorage<'a> {
    storage: &'a WorldStorage,
}

/// Two unpublished row slots owned by a single insertion.
pub struct InsertRows<'a> {
    table: &'a Table,
    variant: &'a crate::archetype::Archetype,
    row: TableRow,
    owns_table_row: bool,
    member: u32,
    completed: bool,
}

impl WorldStorage {
    /// Detaches one live independent value and returns its address and ticks.
    /// # Safety
    /// The caller owns this slot, excludes reads and writes to it, and must
    /// consume the value before any operation can reuse or free the slot.
    pub unsafe fn detach_independent_slot(
        &self,
        component: pi_ecs_types::component::ComponentId,
        entity: pi_ecs_types::entity::Entity,
    ) -> Option<(
        std::ptr::NonNull<u8>,
        pi_ecs_types::change_detection::ComponentTicks,
    )> {
        let backend = self.independent_address(component)?;
        unsafe { backend.as_ref().detach_slot(entity) }
    }

    /// Prepares the independent component slot of an unpublished entity.
    /// # Safety
    /// The caller uniquely owns the entity slot and excludes exclusive backend maintenance.
    pub unsafe fn claim_independent_insert(
        &self,
        component: pi_ecs_types::component::ComponentId,
        entity: pi_ecs_types::entity::Entity,
    ) -> Result<crate::independent_storage::IndependentInsertSlot<'_>, pi_ecs_types::error::EcsError>
    {
        let backend = self.independent_address(component).expect("独立后端缺失");
        unsafe { backend.as_ref().claim_insert(entity) }
    }

    /// # 用途
    /// 为目标原型认领互不重叠的表行和成员行，不独占描述符。
    /// # Safety
    /// 不得与目标 Table 的独占结构维护、整理或追踪配置并发；只允许已授权的追加及点查。
    pub unsafe fn claim_insert_rows(
        &self,
        id: pi_ecs_types::entity::ArchetypeId,
    ) -> Result<InsertRows<'_>, pi_ecs_types::error::EcsError> {
        self.claim_insert_rows_inner(id, None)
    }

    /// Renews the member slot, reusing the physical row for a same-table move.
    /// # Safety
    /// The caller owns the source entity's slots and excludes exclusive maintenance.
    /// A reused row must already be published in the target table.
    pub unsafe fn claim_migration_rows(
        &self,
        id: pi_ecs_types::entity::ArchetypeId,
        reused: Option<TableRow>,
    ) -> Result<InsertRows<'_>, pi_ecs_types::error::EcsError> {
        self.claim_insert_rows_inner(id, reused)
    }

    /// Retires the old member and, on a cross-table move, the old table row.
    /// # Safety
    /// Owns the source slots and has already transferred their values and entity location.
    pub unsafe fn retire_migration_rows(
        &self,
        source: pi_ecs_types::entity::ArchetypeId,
        member: u32,
        table_row: Option<TableRow>,
    ) {
        self.retire_migration_rows_inner(source, member, table_row);
    }
}

impl InsertRows<'_> {
    pub fn row(&self) -> TableRow {
        self.row
    }
    pub fn member(&self) -> u32 {
        self.member
    }
    pub fn slot(
        &self,
        local: bool,
        column: crate::table::ColumnId,
    ) -> Option<std::ptr::NonNull<u8>> {
        self.slot_inner(local, column)
    }
    /// # Safety
    /// 调用方已完整初始化本次认领的所有组件；ticks 属于指定列。
    pub unsafe fn set_ticks(
        &mut self,
        local: bool,
        column: crate::table::ColumnId,
        ticks: pi_ecs_types::change_detection::ComponentTicks,
    ) {
        unsafe { self.set_ticks_inner(local, column, ticks) }
    }
    /// # Safety
    /// 所有值、tick、独立后端均已就绪，entity 属于本次认领。
    pub unsafe fn publish(self, entity: pi_ecs_types::entity::Entity) {
        self.publish_inner(entity)
    }
}

impl Drop for InsertRows<'_> {
    fn drop(&mut self) {
        self.drop_inner()
    }
}

impl WorldStorage {
    /// # 用途
    /// 只对本次写入的表和独立组件存储取得短期独占访问。
    /// # Safety
    /// 调用者排除所访问 Table 和独立后端描述符的其他读写；原型编号发布仍遵守登记串行协议。
    pub unsafe fn structural_write(&self) -> StructuralStorage<'_> {
        Self::structural_write_inner(self)
    }

    pub(crate) fn tables(&self) -> impl Iterator<Item = &Table> {
        self.tables.iter().map(|slot| unsafe { &*slot.get() })
    }

    fn independent_slot(&self, index: usize) -> Option<&std::cell::UnsafeCell<IndependentStorage>> {
        let slot = self.independent_indices.get(index)?.as_ref()?.get() - 1;
        self.independent.get(slot)
    }

    pub(crate) fn column_slot(
        &self,
        id: pi_ecs_types::entity::ArchetypeId,
        column: usize,
    ) -> Option<&std::cell::UnsafeCell<Column>> {
        if id.variant.0 == 0 {
            self.table(id.table)?.rows.columns.get(column)
        } else {
            self.table(id.table)?
                .variants
                .get(usize::from(id.variant))?
                .rows
                .columns
                .get(column)
        }
    }
    /// # 用途
    /// 结构入口为 component/entity 准备值和已启用 tick 的容量；槽代际保持为零。
    /// 未登记返回错误；不发布值，不改变旧活值，调用者仍拥有输入。
    pub fn prepare_independent_tracked(
        &mut self,
        component: ComponentId,
        entity: pi_ecs_types::entity::Entity,
    ) -> Result<(), pi_ecs_types::error::EcsError> {
        self.prepare_independent_tracked_inner(component, entity)
    }
    /// # 用途
    /// 移出前复制同源活槽 tick；缺组件/实体 None，启用项必须有初始化时间，不取得业务值权限。
    pub fn independent_ticks(
        &self,
        component: ComponentId,
        entity: pi_ecs_types::entity::Entity,
    ) -> Option<pi_ecs_types::change_detection::ComponentTicks> {
        self.independent_ticks_inner(component, entity)
    }
    /// # 用途
    /// 结构入口安装已准备空槽，沿 IndependentStorage::insert_tracked 的值→tick→发布状态 协议。
    /// 新增传结构 tick，共有值传移出前快照；调用方先结束所有冲突视图并保持源分配存活。
    pub fn insert_independent_tracked(
        &mut self,
        component: ComponentId,
        entity: pi_ecs_types::entity::Entity,
        value: crate::ptr::OwningPtr<'_>,
        ticks: pi_ecs_types::change_detection::ComponentTicks,
    ) {
        self.insert_independent_tracked_inner(component, entity, value, ticks)
    }
    /// # 用途
    /// targets 无重复且编号同源；未列组件保持原状，tick 为 core 本轮已取得的维护时间。
    /// 独占维护且无活视图/结果；首次或重启分支初始化全部现存 Live 值，已启用不重置。
    /// 关闭分支撤销 tick 数组（仅元数据），重启重新初始化；不改业务值、不补通知。
    /// 先校验并准备全部列/独立存储数组，普通 Err 不改变开关或旧 tick；提交无分配，panic 由 core 标停。
    pub fn apply_tracking(
        &mut self,
        targets: &[TrackingTarget],
        tick: pi_ecs_types::change_detection::ChangeTick,
    ) -> Result<(), pi_ecs_types::error::EcsError> {
        self.apply_tracking_inner(targets, tick)
    }
    /// # 用途
    /// 独占静止点，core 已撤销准备且确认无引用/视图/批次；先准备公共动作表和返回空间。
    /// 按 Table/variant 顺序，尾 Live 行填前洞，各列及 tick 同移；同步成员 table_row，再紧缩成员。
    /// 移动只转移活值不析构；合并缓冲，提交认领/发布长度并清待整理项；独立存储不参与。
    /// 返回每个位置发生改变实体的最终记录（去重，含 Table 行和成员行），core 在任何业务访问前全部应用。
    /// core 应用记录不分配，不改变当前分区；未完成交接或任意搬移后 panic 必须标停，不重试旧动作。
    /// 普通 Err 仅发生在首次搬移前，物理和逻辑均保持不变；幂等调用允许只合并缓冲，返回空记录。
    pub fn compact(&mut self) -> Result<Vec<CompactedLocation>, pi_ecs_types::error::EcsError> {
        self.compact_inner()
    }
    /// # 用途
    /// table 为同源编号；返回连续已发布前缀尾后界，不含认领未发布行；未知为 NotFound。
    /// 只提供元数据，不授予组件访问；同一次无结构冲突的读取期内使用。
    pub fn published_rows(
        &self,
        table: pi_ecs_types::entity::TableId,
    ) -> Result<u32, pi_ecs_types::error::EcsError> {
        self.published_rows_inner(table)
    }
    /// # 用途
    /// table/row 的 Live 身份副本；未知、未发布、越界或洞 None，不读组件字节。
    /// 结构修改后必须重新定位，不以此副本授予逻辑权限。
    pub fn row_entity(
        &self,
        table: pi_ecs_types::entity::TableId,
        row: TableRow,
    ) -> Option<pi_ecs_types::entity::Entity> {
        self.row_entity_inner(table, row)
    }
    /// # 用途
    /// id 为同源原型，返回成员尾后界（含洞），未知为 NotFound，不用容量代替有效范围。
    pub fn member_len(
        &self,
        id: pi_ecs_types::entity::ArchetypeId,
    ) -> Result<u32, pi_ecs_types::error::EcsError> {
        self.member_len_inner(id)
    }
    /// # 用途
    /// id/row 的完整成员与 Table 行副本；未知、越界或洞 None，不授予值权限。
    /// 调用方排除冲突成员修改；结构操作后旧副本失效，必须重新核验位置。
    pub fn member(
        &self,
        id: pi_ecs_types::entity::ArchetypeId,
        row: u32,
    ) -> Option<MemberLocation> {
        self.member_inner(id, row)
    }
    /// tables 已按布局编号排列，independent 仅普通独立存储组件有实例，archetypes 与 tables 同长。
    /// 各数组使用同一 World 的编号空间；本入口只组装物理所有权，不读取逻辑注册或业务析构能力。
    /// 失败清理未安装的空存储，调用方已有 World 不变；不得传入仍含业务活值的半状态。
    pub fn new(
        tables: Box<[Table]>,
        independent: Box<[Option<IndependentStorage>]>,
    ) -> Result<Self, pi_ecs_types::error::EcsError> {
        Self::world_new_inner(tables, independent)
    }
    /// 按 Table 编号取得只读物理表；越界返回 None。
    pub fn table(&self, table: pi_ecs_types::entity::TableId) -> Option<&Table> {
        self.tables
            .get(usize::from(table))
            .map(|slot| unsafe { &*slot.get() })
    }
    /// 按组件编号取得只读独立存储后端；未登记或编号越界返回 None。
    pub fn independent(&self, component: ComponentId) -> Option<&IndependentStorage> {
        Self::independent_inner(self, component)
    }
    /// 在目标原型尾部追加成员并返回成员行号；调用前该行组件值已写入。
    /// 成员行严格小于 2^20，与 EntityLocation 编码一致；尾后界可等于 2^20，此时拒绝继续追加。
    /// 容量/编号错误在成员发布前返回且成员目录不变；调用方须在移交组件值前预检相同容量，
    /// 若进入不可回滚的搬值阶段后仍出现该错误，沿结构失败标停，不伪造位置或丢失值责任。
    /// 不复用成员洞；Alter 先遍历已有目标再遍历源，新增目标不加入当前成员借用/游标的固定原型列表，下次 ParamSet 重绑按已发布结构重建。
    pub fn append_member(
        &mut self,
        id: pi_ecs_types::entity::ArchetypeId,
        entity: pi_ecs_types::entity::Entity,
        table_row: TableRow,
    ) -> Result<u32, pi_ecs_types::error::EcsError> {
        Self::append_member_inner(self, id, entity, table_row)
    }
    /// 移除目标原型的成员行；洞由后续整理处理。
    pub fn remove_member(&mut self, id: pi_ecs_types::entity::ArchetypeId, row: u32) {
        Self::remove_member_inner(self, id, row)
    }
    /// 为低层调用登记只包含 Table 固定列的原型；重复同号请求幂等。
    pub fn prepare_archetype(
        &mut self,
        id: pi_ecs_types::entity::ArchetypeId,
    ) -> Result<(), pi_ecs_types::error::EcsError> {
        Self::prepare_archetype_inner(self, id)
    }

    /// Appends an empty physical variant while existing entries remain readable.
    /// # Safety
    /// The caller must serialize all variant preparation for the target Table, and
    /// must not publish the logical entry until preparation succeeds.
    pub unsafe fn prepare_archetype_shared(
        &self,
        id: pi_ecs_types::entity::ArchetypeId,
    ) -> Result<(), pi_ecs_types::error::EcsError> {
        Self::prepare_archetype_columns(self, id, Box::new([]), None)
    }

    /// Same serialization contract as prepare_archetype_shared; installs the initial column layout.
    pub unsafe fn prepare_archetype_with_columns(
        &self,
        id: pi_ecs_types::entity::ArchetypeId,
        columns: Box<[Column]>,
    ) -> Result<(), pi_ecs_types::error::EcsError> {
        Self::prepare_archetype_columns(self, id, columns, None)
    }

    /// Publishes metadata and initialized columns as one Table variant.
    /// # Safety
    /// All variant publication for the target Table must be serialized.
    pub unsafe fn publish_archetype(
        &self,
        layout: crate::archetype::ArchetypeLayout,
        columns: Box<[Column]>,
    ) -> Result<(), pi_ecs_types::error::EcsError> {
        Self::prepare_archetype_columns(self, layout.id(), columns, Some(layout))
    }

    pub fn archetype(
        &self,
        id: pi_ecs_types::entity::ArchetypeId,
    ) -> Option<&crate::archetype::Archetype> {
        self.table(id.table)?.variants.get(usize::from(id.variant))
    }

    pub fn table_count(&self) -> usize {
        self.tables.len()
    }

    pub fn variant_count(&self, table: pi_ecs_types::entity::TableId) -> usize {
        self.table(table).map_or(0, |table| table.variants.len())
    }

    pub fn archetype_count(&self) -> usize {
        self.archetype_count
            .load(std::sync::atomic::Ordering::Acquire)
    }

    pub fn archetype_column_address(
        &self,
        id: pi_ecs_types::entity::ArchetypeId,
        column: crate::table::ColumnId,
    ) -> Option<std::ptr::NonNull<Column>> {
        let slot = self
            .table(id.table)?
            .variants
            .get(usize::from(id.variant))?
            .rows
            .columns
            .get(column.0 as usize)?;
        std::ptr::NonNull::new(slot.get())
    }

    pub fn archetype_column_mut(
        &mut self,
        id: pi_ecs_types::entity::ArchetypeId,
        column: crate::table::ColumnId,
    ) -> Option<crate::column::ColumnMaintenance<'_>> {
        let table = self.tables.get_mut(usize::from(id.table))?.get_mut();
        Self::variant_column_maintenance(table, &self.dirty_columns, id.variant, column)
    }

    pub fn prepare_archetype_row(
        &mut self,
        id: pi_ecs_types::entity::ArchetypeId,
        row: usize,
    ) -> Result<(), pi_ecs_types::error::EcsError> {
        self.table_mut(id.table)
            .expect("原型未登记")
            .prepare_variant_row(id.variant, row)
    }
}

impl WorldStorage {
    /// # 用途
    /// 维护 table 的行和列；返回受限借用而非可替换 Table 的 &mut，不提供 DerefMut/解包。
    /// 越界 None；self 独占期排除所有运行视图和组件结果，缓存裸地址不构成活引用。
    pub fn table_mut(
        &mut self,
        table: pi_ecs_types::entity::TableId,
    ) -> Option<TableMaintenance<'_>> {
        self.table_maintenance_inner(table)
    }
}
/// # 用途
/// 固定 Table 的独占维护能力；只提供行/列操作，不提供替换 Table 或其列数组的能力。
pub struct TableMaintenance<'a> {
    /// 固定 Table 私有借用；不能穿过公开签名逃逸，调用结束归还原 WorldStorage。
    pub(crate) table: &'a mut Table,
    pub(crate) dirty_columns: &'a pi_append_vec::AppendVec<DirtyColumn>,
}
impl TableMaintenance<'_> {
    /// # 用途
    /// 认领空行并准备各列，失败沿 Table::claim_row，不返回业务组件引用。
    pub fn claim_row(&mut self) -> Result<TableRow, pi_ecs_types::error::EcsError> {
        Table::claim_row_inner(self.table, Some(self.dirty_columns))
    }
    /// # 用途
    /// 发布已完整初始化行，entity 和 row 满足 Table 发布顺序；错误不补发未完成行。
    pub fn publish_row(
        &mut self,
        row: TableRow,
        entity: pi_ecs_types::entity::Entity,
    ) -> Result<(), pi_ecs_types::error::EcsError> {
        self.table.publish_row(row, entity)
    }
    /// # 用途
    /// 退休 row，不移动其他行；调用方已交接业务值责任并结束该行引用。
    pub fn retire_row(&mut self, row: TableRow) {
        self.table.retire_row(row)
    }
    /// # 用途
    /// column 为冻结列号；返回不可替换列的维护能力，越界 None。
    pub fn column_mut(
        &mut self,
        column: crate::table::ColumnId,
    ) -> Option<crate::column::ColumnMaintenance<'_>> {
        let archetype = pi_ecs_types::entity::ArchetypeId {
            table: self.table.layout.id(),
            variant: pi_ecs_types::entity::VariantId(0),
        };
        let mut maintenance = self.table.column_mut(column)?;
        maintenance.registration = Some((self.dirty_columns, DirtyColumn { archetype, column }));
        Some(maintenance)
    }
}

impl WorldStorage {
    /// # 用途
    /// 仅关闭时扫描已分配的独立存储区段，撤销一个已发布槽的拥有责任；跳过预留槽。
    /// 返回组件编号及唯一拥有值地址；取尽 None，损坏 panic，不分配、不析构、不缩容或替换固定分配。
    /// # Safety
    /// World 已 Closing/Stopped，全部借用/视图结束且局部移出责任已收束，之后不恢复普通存储操作。
    /// 调用者逐份接管返回值（ZST 不按地址去重），不得覆盖/增长来源；源 storage 分配保活至 WholeState 释放完成。
    pub unsafe fn take_one_independent_for_shutdown_raw(
        &mut self,
    ) -> Option<(ComponentId, std::ptr::NonNull<u8>)> {
        unsafe { self.take_one_independent_for_shutdown_raw_inner() }
    }
    /// # 用途
    /// component 为已冻结编号；导出同一稳定独立存储分配体的非拥有地址，缺失 None，不授予值访问。
    /// 地址仅在原 WorldStorage 存活期有效，不从临时对象引用派生、不缓存值缓冲地址。
    pub fn independent_address(
        &self,
        component: ComponentId,
    ) -> Option<std::ptr::NonNull<IndependentStorage>> {
        self.independent_address_inner(component)
    }
    /// # 用途
    /// 为 entity 在 component 后端准备槽；未登记返回错误，不隐式创建后端，失败语义沿 IndependentStorage::prepare。
    /// 独占结构操作排除所有组件结果和运行视图，不替换容器，不新增独立维护阶段。
    pub fn prepare_independent(
        &mut self,
        component: ComponentId,
        entity: pi_ecs_types::entity::Entity,
    ) -> Result<(), pi_ecs_types::error::EcsError> {
        self.prepare_independent_inner(component, entity)
    }
    /// # 用途
    /// 将 value 安装到 component 的已准备空槽；后端必须存在，拥有责任与失败语义沿 insert。
    /// 调用方已结束相关借用，完整结构发布由 core 承担，不替换整个独立存储容器。
    pub fn insert_independent(
        &mut self,
        component: ComponentId,
        entity: pi_ecs_types::entity::Entity,
        value: crate::ptr::OwningPtr<'_>,
    ) {
        self.insert_independent_inner(component, entity, value)
    }
    /// # 用途
    /// 移出 component/entity 的值责任，未登记或缺值 None；结果借用结构操作期，不析构移出值。
    pub fn remove_independent(
        &mut self,
        component: ComponentId,
        entity: pi_ecs_types::entity::Entity,
    ) -> Option<crate::ptr::OwningPtr<'_>> {
        self.remove_independent_inner(component, entity)
    }
    /// # 用途
    /// 移入已准备空槽；component 必须登记且 source/layout 匹配，不释放源分配，不替换容器。
    /// # Safety
    /// 满足 IndependentStorage::insert_raw 的全部类型、唯一责任和源失效前提，无活结果或视图。
    pub unsafe fn insert_independent_raw(
        &mut self,
        component: ComponentId,
        entity: pi_ecs_types::entity::Entity,
        source: *mut u8,
        layout: std::alloc::Layout,
    ) {
        self.insert_independent_raw_inner(component, entity, source, layout)
    }
    /// # 用途
    /// 移出 component/entity 的拥有值地址；缺失 None，消费前不得覆盖或增长源存储，不构造维护对象。
    /// # Safety
    /// 满足 IndependentStorage::remove_raw 的唯一责任和地址消费前提，所有相关引用与视图已结束。
    pub unsafe fn remove_independent_raw(
        &mut self,
        component: ComponentId,
        entity: pi_ecs_types::entity::Entity,
    ) -> Option<*mut u8> {
        self.remove_independent_raw_inner(component, entity)
    }
}

impl WorldStorage {
    /// # 用途
    /// 在无活视图时将过期标记钉在当前有效窗口之外，避免下一圈误读。
    pub fn age_change_ticks(&mut self, now: pi_ecs_types::change_detection::ChangeTick) {
        self.age_change_ticks_inner(now);
    }
}

impl StructuralStorage<'_> {
    /// # 用途
    /// 短借一个已授权表的结构维护操作。
    pub fn table_mut(
        &mut self,
        table: pi_ecs_types::entity::TableId,
    ) -> Option<TableMaintenance<'_>> {
        self.table_mut_inner(table)
    }

    /// # 用途
    /// 短借一个已授权独立后端；调用方不得替换后端或移动描述符。
    /// # Safety
    /// 保持后端类型、身份和发布状态的原契约，不移动内部描述符或使缓存地址失效。
    pub unsafe fn independent_mut(
        &mut self,
        component: ComponentId,
    ) -> Option<&mut IndependentStorage> {
        self.independent_mut_inner(component)
    }
}

impl TableMaintenance<'_> {
    /// # 用途
    /// 短借本表已登记变体的一列。
    pub fn variant_column_mut(
        &mut self,
        variant: pi_ecs_types::entity::VariantId,
        column: crate::table::ColumnId,
    ) -> Option<crate::column::ColumnMaintenance<'_>> {
        self.variant_column_mut_inner(variant, column)
    }

    /// # 用途
    /// 准备本表变体的空行槽，不发布成员。
    pub fn prepare_variant_row(
        &mut self,
        variant: pi_ecs_types::entity::VariantId,
        row: usize,
    ) -> Result<(), pi_ecs_types::error::EcsError> {
        self.prepare_variant_row_inner(variant, row)
    }

    /// # 用途
    /// 将完整初始化的成员与表行映射发布到本表变体尾部。
    pub fn append_member(
        &mut self,
        variant: pi_ecs_types::entity::VariantId,
        entity: pi_ecs_types::entity::Entity,
        table_row: TableRow,
    ) -> Result<u32, pi_ecs_types::error::EcsError> {
        self.append_member_inner(variant, entity, table_row)
    }

    /// # 用途
    /// 在本表变体退休成员，保留洞给结构整理。
    pub fn remove_member(&mut self, variant: pi_ecs_types::entity::VariantId, row: u32) {
        self.remove_member_inner(variant, row)
    }
}
