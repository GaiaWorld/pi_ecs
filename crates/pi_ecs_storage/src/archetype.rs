//! Table 所有的原型，以及可独立保活的不可变布局。
use crate::{
    entity_columns::EntityColumns,
    table::{ColumnId, TableLayout, TableRow},
};
use pi_ecs_types::{
    component::ComponentId,
    entity::{ArchetypeId, TableId},
};
use std::sync::Arc;

/// # 用途
/// 一个已发布原型，拥有成员、与成员同行的 Table 行号和本地列。
pub struct Archetype {
    layout: ArchetypeLayout,
    pub(crate) rows: EntityColumns,
    pub(crate) table_rows: pi_arr::Arr<TableRow>,
}

impl Archetype {
    pub(crate) fn new(layout: ArchetypeLayout, rows: EntityColumns) -> Self {
        Self {
            layout,
            rows,
            table_rows: pi_arr::Arr::new(),
        }
    }

    /// # 用途
    /// 返回本 World 中的完整原型编号。
    pub fn id(&self) -> ArchetypeId {
        self.layout.id()
    }

    /// # 用途
    /// 返回拥有此原型的 Table 编号。
    pub fn table_id(&self) -> TableId {
        self.layout.table_id()
    }

    /// # 用途
    /// 借用组件布局，不取得任何组件值或成员的访问权限。
    pub fn layout(&self) -> &ArchetypeLayout {
        &self.layout
    }
}

/// # 用途
/// 描述原型的三类组件。克隆布局只共享不可变切片，不借用物理成员或列。
#[derive(Clone)]
pub struct ArchetypeLayout {
    id: ArchetypeId,
    table_layout: TableLayout,
    local_components: Arc<[ComponentId]>,
    independent_components: Arc<[ComponentId]>,
}

impl ArchetypeLayout {
    /// # 用途
    /// 构造待发布布局。两个列表必须升序、无重复，并与彼此和 Table 列互斥。
    pub fn new(
        id: ArchetypeId,
        table_layout: TableLayout,
        local_components: Box<[ComponentId]>,
        independent_components: Box<[ComponentId]>,
    ) -> Self {
        assert_eq!(id.table, table_layout.id());
        assert!(local_components.windows(2).all(|pair| pair[0] < pair[1]));
        assert!(
            independent_components
                .windows(2)
                .all(|pair| pair[0] < pair[1])
        );
        assert!(
            local_components
                .iter()
                .all(|id| table_layout.columns().binary_search(id).is_err()
                    && independent_components.binary_search(id).is_err())
        );
        assert!(
            independent_components
                .iter()
                .all(|id| table_layout.columns().binary_search(id).is_err())
        );
        assert!(
            id.variant.0 != 0 || (local_components.is_empty() && independent_components.is_empty())
        );
        Self {
            id,
            table_layout,
            local_components: local_components.into(),
            independent_components: independent_components.into(),
        }
    }

    /// # 用途
    /// 返回布局对应的完整编号；预览编号可能在发布前重算。
    pub fn id(&self) -> ArchetypeId {
        self.id
    }

    /// # 用途
    /// 更新尚未发布布局的变体编号，保持所属 Table 不变。
    pub fn with_variant(mut self, variant: pi_ecs_types::entity::VariantId) -> Self {
        assert!(variant.0 != 0);
        self.id.variant = variant;
        self
    }

    /// # 用途
    /// 返回所属 Table 的编号。
    pub fn table_id(&self) -> TableId {
        self.id.table
    }

    /// # 用途
    /// 借用所属 Table 的固定列布局。
    pub fn table_layout(&self) -> &TableLayout {
        &self.table_layout
    }

    /// # 用途
    /// 返回原型本地列的组件编号，下标就是列号。
    pub fn local_components(&self) -> &[ComponentId] {
        &self.local_components
    }

    /// # 用途
    /// 返回使用 World 独立存储的组件编号。
    pub fn independent_components(&self) -> &[ComponentId] {
        &self.independent_components
    }

    /// # 用途
    /// 查询仅允许列存储的组件来源；不搜索独立组件。
    pub fn column_storage_of(&self, id: ComponentId) -> Option<ComponentStorage> {
        self.table_layout
            .columns()
            .binary_search(&id)
            .ok()
            .map(|i| ComponentStorage::TableColumn(ColumnId(i as u32)))
            .or_else(|| {
                self.local_components
                    .binary_search(&id)
                    .ok()
                    .map(|i| ComponentStorage::LocalColumn(ColumnId(i as u32)))
            })
    }

    /// # 用途
    /// 查询组件的值存储位置，缺席时返回 None。
    pub fn storage_of(&self, id: ComponentId) -> Option<ComponentStorage> {
        self.column_storage_of(id).or_else(|| {
            self.independent_components
                .binary_search(&id)
                .ok()
                .map(|_| ComponentStorage::Independent)
        })
    }

    /// # 用途
    /// 判断组件是否属于这个原型，无需取得组件值。
    pub fn contains(&self, id: ComponentId) -> bool {
        self.storage_of(id).is_some()
    }

    /// # 用途
    /// 按编号升序遍历组件及其来源，不分配完整组件列表。
    pub fn components(&self) -> impl Iterator<Item = (ComponentId, ComponentStorage)> + Clone + '_ {
        let groups = [
            self.table_layout.columns(),
            &self.local_components,
            &self.independent_components,
        ];
        let mut positions = [0; 3];
        std::iter::from_fn(move || {
            let (group, id) = groups
                .iter()
                .enumerate()
                .filter_map(|(group, ids)| ids.get(positions[group]).map(|&id| (group, id)))
                .min_by_key(|&(_, id)| id)?;
            let column = ColumnId(positions[group] as u32);
            positions[group] += 1;
            Some((
                id,
                match group {
                    0 => ComponentStorage::TableColumn(column),
                    1 => ComponentStorage::LocalColumn(column),
                    _ => ComponentStorage::Independent,
                },
            ))
        })
    }

    /// # 用途
    /// 按编号升序遍历完整组件集合。
    pub fn component_ids(&self) -> impl Iterator<Item = ComponentId> + Clone + '_ {
        self.components().map(|(id, _)| id)
    }
}

/// # 用途
/// 组件在某个原型中的值地址来源，用于绑定取值计划。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ComponentStorage {
    /// # 用途
    /// 使用 Table 物理行读取共享 Table 列。
    TableColumn(
        /// # 用途
        /// 所属 Table 布局内的列号。
        ColumnId,
    ),
    /// # 用途
    /// 使用原型成员行读取本地列。
    LocalColumn(
        /// # 用途
        /// 原型布局内的本地列号。
        ColumnId,
    ),
    /// # 用途
    /// 使用完整实体键读取 World 独立存储。
    Independent,
}
