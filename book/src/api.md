# API 索引

从 `use pi_ecs::prelude::*;` 取得常用类型；在系统参数等专题中按模块导入其余接口。精确签名、返回值、错误与安全前提请打开本地 rustdoc。

~~~sh
cargo doc --workspace --no-deps --locked --open
~~~

## 按任务找入口

| 任务 | 路径 | 章节 |
| --- | --- | --- |
| 操作 World、实体键与位置 | `pi_ecs::{world, entity, entity_store, partition}`、`core::{entity_scope, owned_entity, destruction, shutdown}` | [World](world.md) |
| 登记组件、创建或迁移原型 | `component`、`core::{registry, bundle, bundle_input, insert, alter, archetype}`、`schedule::insert` | [组件](components.md) |
| 查组件、按键取值、管理底层授权 | `core::{query, lookup, query_data, query_fetch, query_filter, query_iter, access, unsafe_world_cell}` | [查询](queries.md)、[扩展](advanced.md) |
| 存储布局和实体关系 | `pi_ecs::{archetype, table}`、`core::{entity_container, component_policy}`、`pi_ecs_storage::{column, storage, independent_storage}` | [存储](storage.md) |
| 资源、Local、参数组合 | `core::resource`、`schedule::{resource_param, local, param_composition, param_state, system_param}` | [参数](systems.md)、[资源](resources.md) |
| 建系统、选执行器、编排阶段 | `schedule::{system, system_builder, function_adapter, schedule, stage, executor, stage_plan, stage_compose}` | [调度](schedules.md) |
| 状态变化和生命周期通知 | `core::{change_detection, tracking, notification}`、`schedule::notification_reader` | [变化](changes.md) |
| 业务消息、宿主时间和数据流 | `pi_ecs_command::command`、`pi_ecs::sim_time`、`schedule::inter_frame` | [命令与时间](commands.md)、[端口](flows.md) |
| 宿主、插件和图阶段 | `app::{app, defaults, plugin}`、`schedule::{behavior, render_stage}` | [App](app.md)、[图阶段](graphs.md) |
| 错误、扩展和预留恢复 | `error`、`core::{parameter_registration, snapshot, snapshot_rules}`、`schedule::{snapshot, recovery}`、`partition_systems::plugin` | [扩展与边界](advanced.md) |

表中裸模块路径按 `pi_ecs` 解释；带独立 crate 名的需要该 crate 的依赖。

## 工作区 crate

| crate | 用途 |
| --- | --- |
| `pi_ecs` | 对外聚合入口、prelude、重导出；查看 `src/lib.rs`。 |
| `pi_ecs_types` | 实体、资源、组件标识、通知与变化时间的基础类型、错误报告。 |
| `pi_ecs_storage` | Table、独立存储、实体槽、列与擦除缓冲；底层容器以本 crate rustdoc 为准。 |
| `pi_ecs_core` | World、登记、查询与结构修改、实体保活、资源、通知。 |
| `pi_ecs_schedule` | 系统适配、参数、执行器、阶段、调度、行为与数据流。 |
| `pi_ecs_app` | 宿主接入、插件及默认阶段。 |
| `pi_ecs_command` | 类型化即时命令队列、发送和唯一接收资格。 |
| `pi_ecs_sim_time` | 应用模拟时钟、时间与时长、`Timer` / `TimerKey`。 |
| `pi_ecs_partition` | 预留的自动判区插件入口；显式迁区由 Core 提供。 |
| `pi_ecs_macros` | `#[derive(Component)]`、`#[derive(Bundle)]`、`#[derive(QueryData)]`、`#[derive(QueryFilter)]` 与 `#[derive(SystemParam)]`。 |

## 继续阅读

- [使用示例](examples.md)、[Bevy ECS 迁移对照](bevy.md)
