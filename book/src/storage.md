# 关系、分区与物理存储

实体身份、当前分区、完整组件集合和实际数据槽各自独立。先用行为语义选组件，再按访问模式考虑物理布局。

## 怎么用

| 概念 | 如何理解与使用 |
| --- | --- |
| 出生域 | 插入时选择 `AllocationDomain`，以后迁区不修改键中的出生域。 |
| 当前分区 | 从实体位置读取。宿主用 `EntityScope::move_partition` 显式移动，仅改当前分区，不移动组件值，也不生成组件变化。 |
| Table 与原型 | Table 是物理基础表，原型描述完整组件集合。可登记基础表；自动选表优先覆盖更多组件，同等覆盖按登记顺序。不同原型可共享基础表。 |
| `TableEligible` | 被基础表覆盖时走 Table 列；否则走原型自己的列。 |
| `IndependentOnly` | 走以出生域及槽定位、校验代际的独立存储，不随表或原型成员行搬移。 |

关系组件的 `Component::Access` 可提供专用访问对象。强关系可以保活目标；弱关系不会替调用方持有 strong，升级仍需成功取得拥有责任。读取裸键不增持；拥有型读取取得或移交责任，具体看各容器方法。强弱数组和链式容器的构造输入、增删方法和约束见 `core::bundle_input`、`core::owned_entity` 与 `core::entity_container`。

## 何时用

分区适合建模运行区域，不能据此假设并行执行或自动判区。结构变更可以留下物理洞；`World::compact_storage` 在宿主取得独占维护权时主动整理，不是阶段的固定操作，也不生成业务变化。避免缓存行号或跨结构写保留业务值地址。

## 继续阅读

- [World 与实体生命周期](world.md)、[扩展与未实现边界](advanced.md)
- 用例：`crates/pi_ecs_core/tests/{identity_domain,component_policy_api}.rs`、`crates/pi_ecs_storage/tests/{independent_backend_api,maintenance}.rs`。
