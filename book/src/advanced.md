# 扩展接口、错误与恢复边界

本页用于编写基础库适配器、定位运行失败和判断工作区尚未实现的功能。普通业务逻辑优先使用已有安全入口。

## 怎么用

| 扩展点 | 先读什么 | 需要保证什么 |
| --- | --- | --- |
| 自定义查询描述和过滤 | `core::query::{QueryData, QueryFilter}`、`core::query_fetch` | 如实声明值、跟踪与 tick 访问；结构匹配不可代替动态过滤，必须沿用本次授权。 |
| 组件访问策略与输入安装 | `core::component_policy`、`core::bundle`、`core::bundle_input` | 保留来源 World、布局和已安装值的唯一清偿责任。 |
| 自定义参数与阶段 | `schedule::system_param`、`core::parameter_registration`、`schedule::stage` | 声明与实际取参一致；生命周期的登记、运行和清偿按同源 World 与访问树执行。 |
| 诊断 | `error` 中的 `EcsError`、分类与上下文类型 | 区分未登记、缺值、实体不存在、不匹配、访问冲突和停止；不要通过字符串匹配来替代已有的分类。 |

自定义查询的完整实现见 `crates/pi_ecs_core/tests/custom_fetch_api.rs`。同一个读取声明必须对范围成立：仅看到当前一个原型，不足以证明全 Table 都匹配。针对协议的安全前提以 rustdoc 和源码为准。

### 按症状排查

| 症状 | 先检查 | 如何修正 |
| --- | --- | --- |
| 必需资源系统无法启动 | 类型是否已登记，值是否已插入 | 在正确 World 插入资源；若缺值是合法分支，把参数改为可选。 |
| 同时使用的参数访问冲突 | 同一系统是否同时持有两个写者，或结构写与查询重叠 | 拆成两个系统，或用 ParamSet 缩短每次借用；只有真正互斥的查询才用过滤证明。 |
| 点查不到实体 | 键是否属于当前 World，实体是否还活着，过滤和所需组件是否通过 | 区分 NoSuchEntity 和 NotMatched；若只有可选字段缺失，则检查字段的 Option。 |
| 初始化后加了系统但不运行 | 调用的 ScheduleLabel 与阶段序列是否包含它，控制流是否激活它 | 先检查宿主实际推进的标签、阶段和条件，再查系统参数初始化错误。 |
| 收到让行结果但消息仍在 | 帧推零点和预留时长是否已经到达 | 下一次宿主帧间再次调用；让行本来就不消费队列。 |

## 失败与功能边界

- 可恢复的参数准备拒绝（例如必需资源值缺失）可以修正后再推进。已完成的修改不会回滚；重试是新一轮。不可恢复的 World 停止允许清理，不能靠捕获错误或 panic 后继续模拟。
- `GameSnapshot`、`GameRecovery` 和 App 上的捕获／恢复入口是预留设计，当前不是可用的快照或回滚服务。保存策略的类型存在也不等于整个快照功能可用。
- `PartitionPlugin` 的自动判区尚未交付；宿主显式迁区可用。并行执行器、Bevy 式任意 World 命令缓冲、通用观察者和消息广播也不属于当前可用接口。
- 公开派生宏为 `Component`、`Bundle`、`QueryData`、`QueryFilter` 和 `SystemParam`。需要覆盖自动路径解析时，`#[component(crate = path)]` 和 `#[query_filter(crate = path)]` 指向 Core，`#[system_param(crate = path)]` 指向 Schedule；后者仍须能从 Cargo 直接依赖或 facade 解析 Core。

## 继续阅读

- [API 索引](api.md)、[从 Bevy ECS 迁移](bevy.md)
- 核对用例：`crates/pi_ecs_core/tests/{custom_fetch_api,error_report_api,access_rules}.rs`、`crates/pi_ecs_schedule/tests/system_params.rs`。
