# World 与实体生命周期

World 是运行数据的边界。实体键只在来源 World 内解释：不同 World 可能出现同号键，需要跨运行关联时请另存业务 ID。

## 怎么用

1. 用 `World::new` 创建单分区 World，或用 `World::with_partitions::<N>` 固定分区数。先登记组件、表、资源等，再 `finish_registration`。交给 App 时由 `App::finish` 冻结。
2. 用 `entity_scope` 创建、查看或编辑实体；`read_scope` 给出 `WorldPin`，用于宿主只读访问；`write_scope` 给出 `WorldWrite`，用于宿主写唯一资源。借用受限，冲突会被拒绝。
3. `EntityScope::insert` 返回带初始 strong 的 `OwnedEntity`。`entity()` 只提取键；`try_clone()` 新增一份 strong；`try_acquire` 从可增持的实体取得 strong。作用域内的拥有对象不能逃逸。
4. 最后一份强引用责任（strong）归还时，实体先成为销毁候选；此时可能仍查得到，但不能再增持。独立 World 可显式 `flush_destruction`；成功的普通 `SystemStage` 会收束销毁。实际销毁后，旧键不再定位到该实体。

## 何时用

普通用户优先通过拥有责任管理生命周期。强关系组件可以承担跨系统的保活责任。`OwnedEntity::forget` 将释放责任交给调用方；教程里仅在一次性程序留到整体关闭的场景使用。不要把它当作默认创建方式。底层 `EntityScope::delete` 是 `unsafe`，需遵守该函数的安全前提。

`World::close` 负责整体清偿，包括强引用环；通知回收、实体销毁和物理压实是不同操作。

## 继续阅读

- [可运行的实体示例](getting-started.md)、[关系、分区与物理存储](storage.md)
- 源码：`crates/pi_ecs_core/src/{world,entity_scope,owned_entity,destruction,shutdown}.rs`；用例：`crates/pi_ecs_core/tests/entity_scope_api.rs`。
