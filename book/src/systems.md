# 系统与系统参数

系统通常是普通函数。参数类型既告诉系统本次能取得什么，也告诉调度器它会读写哪些数据。

## 怎么用

- 有默认参数配置时，直接用 `stage.add_system(function)` 登记普通函数或闭包。阶段自动分配系统 ID，返回供 `before` / `after` 使用的稳定槽位。
- 把 `SystemBuilder::with_config(function, (...))` 直接传给 `stage.add_system`，即可指定参数配置。元组位置对应函数参数，例如 `((), LocalConfig::new(0))` 给第二个参数的 Local 提供初值。
- 普通适配器提供单位输入、无输出；传递业务值时用[系统端口](flows.md)。`SystemParam` 的声明、注册、准备、取值和清偿由调度统一管理。

| 想访问 | 参数入口 |
| --- | --- |
| 组件和实体 | `Query`、`Lookup`、`Insert`、`QueryAlter` |
| 共享资源或私有状态 | `Res`、`ResMut`、`MultiRes`、`MultiResMut`、`Local` |
| 观察变化 | `AddedReader`、`ChangedReader`、`RemovedReader` |
| 消费业务消息 | 系统函数直接声明 `mut inbox: CommandRead<'_, C>`；宿主才持有 `CommandReceiver<C>` |
| 把互斥访问分成几段 | `ParamSet` |

## 给参数组合起名字

`#[derive(SystemParam)]` 可把查询、资源和 Local 等合进一个具名结构体。首版支持一个运行借用生命周期和最多八个命名字段。例如 `struct Step<'w> { config: Res<'w, Config>, count: Local<'w, u32> }` 派生后，普通系统函数可接收 `Step<'_>`。显式配置用 `SystemBuilder::with_config(step, (((), LocalConfig::new(0)),))`：外层对应函数参数，内层对应派生字段。配置可用默认值时直接调用 `stage.add_system(step)`。

命名组合中的字段是同时借用，冲突仍会被拒绝。`ParamSet` 的声明类型和运行时视图不同，不能直接写成派生字段；需要并列使用时沿用手写 `SystemFunction` 的适配入口。

## 何时用 ParamSet

命令参数不会自动为发送系统与消费系统建立顺序边。需要同一轮按序交接时，显式排阶段或系统顺序，或改用有触发边的[系统端口](flows.md)。

同时声明两项可能冲突的访问会被拒绝。若两个组件查询确实互斥，使用可证明的 `With<A>` / `Without<A>` 条件；仅使用两个不同标记并不能证明互斥。若访问确实重叠，用 `ParamSet` 的 `p0()`、`p1()` 依次短借，结束第一段才进入下一段。它不允许同时保留两个冲突结果，也不隐藏成员的调度访问声明。

## 继续阅读

- [运行第一个系统](first-system.md)、[资源与本地状态](resources.md)、[扩展 SystemParam](advanced.md)
- 用例：`crates/pi_ecs_schedule/tests/{system_params,function_call}.rs`；实现入口：`crates/pi_ecs_schedule/src/{system_builder,system_param,param_composition}.rs`。
