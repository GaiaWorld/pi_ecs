# 查询与实体定位

`Query<Q, F>` 用 Q 描述返回的数据、用 F 描述匹配条件。一个查询既能扫描成员，也能按已知实体键点查。

## 怎么用

| 目的 | 查询描述或调用 | 结果 |
| --- | --- | --- |
| 同时取多个值 | `(Entity, &'static Position, Option<&'static Velocity>)` | 返回键和位置；缺速度时第三项为 `None` |
| 给结果字段命名 | 在具名结构体上 `#[derive(QueryData)]` | 生成 `<Name>Item`，保留字段名；支持只读投影 |
| 按组件存在性过滤 | `With<T>`、`Without<T>`、元组 AND、`Or<(A, B)>` | 只影响是否匹配，存在性检查不读取组件值 |
| 按写入时间过滤 | `Added<T>`、`Changed<T>` | 匹配观察窗口内的活组件；不读取通知队列 |
| 遍历或点查 | `iter` / `iter_mut`，`get` / `get_mut` | 共享方法使用只读投影；可变结果短借查询 |
| 只按键访问 | `Lookup<Q, F>` | 支持点查与批量，不声明成员扫描 |
| 取多个已知实体 | `get_many` / `get_many_mut`；`iter_many` / `iter_many_mut` | 固定可变批量拒绝重复键；流式可变结果短借游标，允许依次访问重复键 |

调度内将查询写为系统参数。宿主在 World 冻结后用 `query_state` 或 `query_state_filtered` 创建长期状态，再在 `EntityScope` 内用 `bind_query` 或 `bind_read_query` 取本次查询。不再使用时调用 `QueryState::unregister_tracking` 清偿登记。变化过滤的宿主调用使用提供观察窗口的绑定方法。

## 关键规则

反复使用的过滤条件可以写成 `#[derive(QueryFilter)]` 的结构体，例如 `struct Moving(With<Velocity>, Without<Paused>);`，再把 `Moving` 用作 `Query` 的第二个类型参数。字段按 AND 组合；需要 OR 时，把 `Or<(A, B)>` 写成一个字段。宏从 `pi_ecs::prelude` 导入，过滤构件从 `pi_ecs::core::query_filter` 导入。

查询状态保存匹配计划，新增原型会在重新绑定时纳入，不缓存业务结果。用写查询的共享方法不会标记变化，但系统的访问声明仍是写。一个实体不存在与存在但不匹配是不同错误；不要把所有 `get` 错误当成「可选组件缺失」。

## 继续阅读

- [第一个可变查询](first-system.md)、[变化检测](changes.md)、[系统参数冲突](systems.md)
- 仓库示例：`examples/motion.rs`；API：`crates/pi_ecs_core/src/{query,query_filter,lookup,query_batch}.rs`。
