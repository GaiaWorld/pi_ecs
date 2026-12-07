# 从 Bevy ECS 迁移：专题对照

参考：[官方快速入门的 ECS 一章](https://bevy.org/learn/quick-start/getting-started/ecs/)、[bevy_ecs 0.20.0 crate 文档](https://docs.rs/bevy_ecs/0.20.0/bevy_ecs/)、[官方 ECS 示例](https://bevy.org/examples/#ecs-entity-component-system)。站点文章与示例索引会更新；crate 接口对照以固定版本为基准。下面给的是迁移思路，不是源码兼容承诺。

## crate 指南与模块覆盖

| Bevy 概念、功能与模块 | pi_ecs 去向与语义区别 |
| --- | --- |
| Concepts、Using；`world`、`entity`、`spawn` | [入门](getting-started.md)、[World 与实体](world.md)。创建有初始 strong；裸键不保活。相关实体生成由组件和应用代码组合。 |
| Components、Bundles；`component`、`bundle`、`name` | [组件与 Bundle](components.md)。普通组件可派生 Component，存储策略仍在 World 中登记；名称可自定义成普通组件。 |
| Query Filters；`query`、`entity_disabling` | [查询](queries.md)。启用/禁用可用自定义标记并显式 `Without<Disabled>`；没有 Bevy 式默认全局查询过滤。 |
| Resources；`resource` | [资源与 Local](resources.md)。除唯一资源外，还有按生产者分槽的多例资源。 |
| Schedules；`schedule`、`system`、`label` | [系统](systems.md)、[调度](schedules.md)、[App](app.md)。宿主推进，阶段内访问推导或显式排序。 |
| `batching` 与并行执行 | [调度](schedules.md)。串行批量查询可用；没有对应的并行执行／分批策略。 |
| Component Storage；`archetype`、`storage` | [关系、分区与存储](storage.md)。Table、原型本地列和按出生域寻址的独立存储，与 Bevy 的 Table/SparseSet 选择不同。 |
| `hierarchy`、`relationship`、`traversal` | [关系与存储](storage.md)。强/弱容器表达实体引用，遍历或父子规则由应用定义；没有直接兼容的 ChildOf/Children 与事件传播协议。 |
| Change Detection；`change_detection`、`lifecycle` | [变化与通知](changes.md)。查询时间窗口和独立通知流并存；Removed 可借旧值，不是同步生命周期 hook。 |
| Messages；`message` | [类型化命令](commands.md)。应用消息可由即时队列传递，但队列仅有一个拥有型消费者，不是多读者消息流。组件通知读者另有独立游标。 |
| Observers；`event`、`observer` | [数据流](flows.md)可按当前轮次内的新通知唤醒，或按类型交付数据；通知不能启动轮次，也没有通用事件观察者机制。 |
| `reflect`、`template`、实体克隆和跨 World 映射 | [扩展与恢复边界](advanced.md)。无通用等价反射、场景模板或实体克隆管线；Behavior 模板只构造行为图。 |
| `error` | [扩展与错误](advanced.md)。使用分类及上下文定位失败。 |
| `prelude`、重导出、宏、结构体；`intern`、`never` | [API 索引](api.md)。常用入口与子 crate 分类列出；工具型模块 intern/never 没有需迁移的 pi_ecs 公共对应模块。 |

Bevy 延迟结构写迁移时也要重审可见时点：pi_ecs 的 `Insert` 和 `QueryAlter` 成功返回就发布；业务消息队列不会替系统修改 World。

[Bevy 的 Cargo feature 索引](https://docs.rs/crate/bevy_ecs/0.20.0/features)与 crate 首页的能力介绍是两回事。pi_ecs 聚合 crate 当前没有对应的构建开关：`multi_threaded` 对应[串行限制](schedules.md)；`bevy_reflect` 及其子功能、`serialize` 没有通用反射、序列化或快照管线；`bevy_debug_stepping`、`hotpatching` 没有步进调试或代码热替换服务。排错先查[常见症状](advanced.md#按症状排查)。

## 官方 ECS 示例对应表

| Bevy 示例 | 在 pi_ecs 怎么做 |
| --- | --- |
| [Callbacks](https://bevy.org/examples/ecs-entity-component-system/callbacks/) | [系统端口](flows.md)中用已登记目标派发带类型输入；没有组件中存任意系统然后按同语义动态调用的入口。 |
| [Delayed Commands](https://bevy.org/examples/ecs-entity-component-system/delayed-commands/) | [模拟时间](commands.md)由应用计时、到期时交给请求队列或阶段入口，实际操作由消费系统完成。 |
| [Entity disabling](https://bevy.org/examples/ecs-entity-component-system/entity-disabling/) | 在需要跳过的[查询](queries.md)上显式过滤自定义标记。 |
| [Iter Combinations](https://bevy.org/examples/ecs-entity-component-system/iter-combinations/) | [查询](queries.md)可先收集键、应用生成不重复配对，再用 `get_many_mut` 逐对处理；没有同名的组合迭代器。 |
| [Observer Propagation](https://bevy.org/examples/ecs-entity-component-system/observer-propagation/) | 应用通过[关系容器](storage.md)遍历，并用[数据流](flows.md)或系统明确传递消息；没有自动传播。 |
| [Observers](https://bevy.org/examples/ecs-entity-component-system/observers/) | [生命周期 Reader](changes.md)消费订阅后的记录；[通知路由](flows.md)只响应当前帧间轮次新发布的变化，不能从空闲状态触发。自定义业务消息用队列或端口。 |

## 固定版 GitHub 示例对应表

[Bevy v0.20.0 的 examples/ecs 目录](https://github.com/bevyengine/bevy/tree/v0.20.0/examples/ecs)共有 35 个 Rust 文件。官网精选示例是另一个入口，不能代替这份清单。

| 官方源码文件 | pi_ecs 去向与限制 |
| --- | --- |
| [callbacks.rs](https://github.com/bevyengine/bevy/blob/v0.20.0/examples/ecs/callbacks.rs) | [端口](flows.md)：宿主用预登记句柄同步交付，非任意系统组件。 |
| [change_detection.rs](https://github.com/bevyengine/bevy/blob/v0.20.0/examples/ecs/change_detection.rs) | [变化检测](changes.md)：组件活值窗口和独立通知流；资源可用 `Res::is_added/is_changed`。 |
| [component_hooks.rs](https://github.com/bevyengine/bevy/blob/v0.20.0/examples/ecs/component_hooks.rs) | [变化与通知](changes.md)：消费发布记录，无同语义的同步组件钩子。 |
| [contiguous_query.rs](https://github.com/bevyengine/bevy/blob/v0.20.0/examples/ecs/contiguous_query.rs) | [物理存储](storage.md)：了解 Table 扫描，不承诺 Bevy 的连续切片查询接口。 |
| [custom_executor.rs](https://github.com/bevyengine/bevy/blob/v0.20.0/examples/ecs/custom_executor.rs) | [调度](schedules.md)：内置执行器只支持串行；可用自定义 Stage／RenderStage 接应用逻辑，不等价于替换 Schedule 执行器。 |
| [custom_query_param.rs](https://github.com/bevyengine/bevy/blob/v0.20.0/examples/ecs/custom_query_param.rs) | [查询](queries.md)、[扩展](advanced.md)：具名 QueryData、自定义过滤与取值协议。 |
| [custom_schedule.rs](https://github.com/bevyengine/bevy/blob/v0.20.0/examples/ecs/custom_schedule.rs) | [调度](schedules.md)、[App](app.md)：由宿主规定两个命名 Schedule 的相对调用顺序，或在自己的 Schedule 排列 Stage；没有将命名 Schedule 插进默认 Main 执行列表的等价接口。 |
| [delayed_commands.rs](https://github.com/bevyengine/bevy/blob/v0.20.0/examples/ecs/delayed_commands.rs) | [模拟时间](commands.md)：应用定时，交给即时队列或阶段入口。 |
| [dynamic.rs](https://github.com/bevyengine/bevy/blob/v0.20.0/examples/ecs/dynamic.rs) | [组件](components.md)、[扩展](advanced.md)：类型先登记，宿主可按 ComponentId 描述结构修改；无等价的动态类型与原始数据、运行时查询构造器或动态事件观察者。 |
| [ecs_guide.rs](https://github.com/bevyengine/bevy/blob/v0.20.0/examples/ecs/ecs_guide.rs) | [综合教程](ecs-guide.md)：启动、查询、资源、Local 和更新阶段。 |
| [entity_disabling.rs](https://github.com/bevyengine/bevy/blob/v0.20.0/examples/ecs/entity_disabling.rs) | [查询](queries.md)：按需使用标记和显式 Without。 |
| [error_handling.rs](https://github.com/bevyengine/bevy/blob/v0.20.0/examples/ecs/error_handling.rs) | [扩展与错误](advanced.md)：按诊断分类处理，没有兼容的 Bevy 系统错误处理接口。 |
| [extraction.rs](https://github.com/bevyengine/bevy/blob/v0.20.0/examples/ecs/extraction.rs) | [图阶段](graphs.md)：应用可交接渲染数据，没有自动跨 World 提取协议。 |
| [fallible_params.rs](https://github.com/bevyengine/bevy/blob/v0.20.0/examples/ecs/fallible_params.rs) | [资源](resources.md)：可选值与必需参数准备拒绝；Bevy Single、Populated 等基数门槛用[查询](queries.md)实际取项后显式判断。 |
| [fixed_timestep.rs](https://github.com/bevyengine/bevy/blob/v0.20.0/examples/ecs/fixed_timestep.rs) | [模拟时间](commands.md)：宿主按固定步长推进，ECS 不自动运行固定步长调度。 |
| [generic_system.rs](https://github.com/bevyengine/bevy/blob/v0.20.0/examples/ecs/generic_system.rs) | [系统](systems.md)：实例化具体 Rust 泛型函数后交给 SystemBuilder。 |
| [hierarchy.rs](https://github.com/bevyengine/bevy/blob/v0.20.0/examples/ecs/hierarchy.rs) | [关系容器](storage.md)：由应用定义父子规则；没有自动层级传播。 |
| [hotpatching_systems.rs](https://github.com/bevyengine/bevy/blob/v0.20.0/examples/ecs/hotpatching_systems.rs) | [App](app.md)：静止点可管理实例，没有等价的代码热替换服务。 |
| [immutable_components.rs](https://github.com/bevyengine/bevy/blob/v0.20.0/examples/ecs/immutable_components.rs) | [组件](components.md)：应用可只声明读权限；无同语义的 Bevy 派生属性。 |
| [iter_combinations.rs](https://github.com/bevyengine/bevy/blob/v0.20.0/examples/ecs/iter_combinations.rs) | [查询](queries.md)：应用生成配对后逐对批量访问。 |
| [message.rs](https://github.com/bevyengine/bevy/blob/v0.20.0/examples/ecs/message.rs) | [命令](commands.md)：拥有型单消费者队列；不支持同语义广播。 |
| [nondeterministic_system_order.rs](https://github.com/bevyengine/bevy/blob/v0.20.0/examples/ecs/nondeterministic_system_order.rs) | [调度](schedules.md)：用显式依赖表达业务顺序，不依赖并行或回退。 |
| [observer_propagation.rs](https://github.com/bevyengine/bevy/blob/v0.20.0/examples/ecs/observer_propagation.rs) | [关系](storage.md)、[数据流](flows.md)：应用显式遍历和分发。 |
| [observers.rs](https://github.com/bevyengine/bevy/blob/v0.20.0/examples/ecs/observers.rs) | [变化](changes.md)、[数据流](flows.md)：订阅或路由已发布通知。 |
| [one_shot_systems.rs](https://github.com/bevyengine/bevy/blob/v0.20.0/examples/ecs/one_shot_systems.rs) | [帧间派发](flows.md)：已登记入口按需执行，不是 Bevy 的 World 系统注册表。 |
| [parallel_query.rs](https://github.com/bevyengine/bevy/blob/v0.20.0/examples/ecs/parallel_query.rs) | [查询](queries.md)：串行扫描和批量点查；没有并行迭代。 |
| [relationships.rs](https://github.com/bevyengine/bevy/blob/v0.20.0/examples/ecs/relationships.rs) | [关系容器](storage.md)：按强、弱与业务遍历规则建模；反向索引及双向一致性由应用管理。 |
| [removal_detection.rs](https://github.com/bevyengine/bevy/blob/v0.20.0/examples/ecs/removal_detection.rs) | [变化](changes.md)：RemovedReader 事后消费通知，可短借旧值；不是操作内同步观察。 |
| [run_conditions.rs](https://github.com/bevyengine/bevy/blob/v0.20.0/examples/ecs/run_conditions.rs) | [图阶段](graphs.md)：条件控制 run_if 或 branch。 |
| [startup_system.rs](https://github.com/bevyengine/bevy/blob/v0.20.0/examples/ecs/startup_system.rs) | [App](app.md)：宿主显式运行 Startup 标签。 |
| [state_scoped.rs](https://github.com/bevyengine/bevy/blob/v0.20.0/examples/ecs/state_scoped.rs) | [World](world.md)：应用用资源、条件和拥有责任管理状态退出，没有自动 StateScoped 清理。 |
| [system_closure.rs](https://github.com/bevyengine/bevy/blob/v0.20.0/examples/ecs/system_closure.rs) | [系统](systems.md)：可用闭包捕获状态；另可用 Local。 |
| [system_param.rs](https://github.com/bevyengine/bevy/blob/v0.20.0/examples/ecs/system_param.rs) | [系统](systems.md)、[扩展](advanced.md)：支持具名 SystemParam 派生，首版使用一个运行生命周期；直接 ParamSet 字段暂不支持。 |
| [system_piping.rs](https://github.com/bevyengine/bevy/blob/v0.20.0/examples/ecs/system_piping.rs) | [系统端口](flows.md)：在同一 SystemFlow 中按类型连接独立节点；不像 Bevy pipe 将两段组合成单个系统。 |
| [system_stepping.rs](https://github.com/bevyengine/bevy/blob/v0.20.0/examples/ecs/system_stepping.rs) | [调度](schedules.md)：宿主可选阶段序列；没有交互式逐系统步进调试器。 |

更多本仓库可运行用法见[示例集](examples.md)。
