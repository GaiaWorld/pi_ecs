# 资源与系统本地状态

把跨实体共享的配置、计数或队列放在资源里。只属于某个系统实例的状态则用 Local。

## 怎么用

| 需求 | 使用入口 | 准备工作 |
| --- | --- | --- |
| 读唯一资源 | `Res<'_, T>` | 登记类型并插入实例 |
| 改唯一资源 | `ResMut<'_, T>` | 同上；可写解引用标记变化 |
| 允许资源值缺失 | `Option<Res<'_, T>>` / `Option<ResMut<'_, T>>` | 仍须登记类型，缺值取 `None` |
| 多个生产者各写一槽 | `MultiResMut<'_, T>` | `register_multi_resource`；按参数位置使用 `MultiResConfig::new`，或使用可用的默认配置 |
| 读取生产者集合 | `MultiRes<'_, T>` | 读取不消费，物理顺序不承诺等于登记顺序 |
| 系统实例私有计数 | `Local<'_, T>` | `LocalConfig::new(initial)` 或可用的默认配置；值跨次调用保留 |

宿主可插入、替换或移出唯一资源。首次系统初始化才接管 `LocalConfig` 和生产者初值；`App::finish` 不消费这些初值。多例读取可分别检查结构版本和实例变化；生产者注销会释放其槽。Local 不属于 World 的共享资源，也不参与组件变化检测。

## 何时用

多个系统共享同一份配置，用唯一资源；多个系统各自提交汇总用的数据时，用多例资源；单个系统记录上次轮询结果，用 Local。同一个多例类型的生产者、读者或同一唯一资源的互斥参数，在同一系统内要按访问规则组合。

## 继续阅读

- [系统参数](systems.md)、[变化检测](changes.md)
- 端到端用例：`crates/pi_ecs_schedule/tests/{system_params,multi_resource_producers}.rs`；API：`crates/pi_ecs_schedule/src/{resource_param,local}.rs`。
