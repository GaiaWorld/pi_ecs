# 控制流、实体行为与渲染阶段

按「谁拥有状态」选择图：普通系统图每次进入决定运行路径，实体行为图按绑定保留等待，渲染图交给应用的 runner。

## 怎么用

| 用途 | 组装方法 | 运行结果 |
| --- | --- | --- |
| 编排普通系统 | `SystemStage::new`，登记系统及 `add_condition`，用 `chain`、`group`、`run_if`、`branch` 组成 `Step` 后 `compose` | 条件在一次进入中由图求值；仅选中分支运行，自动排序边不会激活其他分支 |
| 安装原生普通图 | 先用 `SystemStage::new_graph` 建阶段，从 `graph_config()` 取得 `GraphStage`；登记系统和条件节点，调用 `set_graph`，再将阶段加入 Schedule | 普通图阶段每次进入构建本次图；未安装图工厂不能运行 |
| 持续运行实体行为 | `BehaviorStage` 注册模板、动作及唤醒系统，实体装入 `Behavior::new(template)` | 同一实体绑定保留图状态；同一动作系统实例可跨实体复用 |
| 委托应用执行渲染图 | `RenderStage::new(id, graph, runner)` | 由应用的执行回调（runner）运行图，不申请 ECS Executor |

### 实体行为的等待与唤醒

动作可返回 `ActionOutcome::Done(result)` 或 `Running`。需要异步等待时，在该动作中记录 `current_wait_id()` 和实体键；唤醒系统交付带实体和等待身份的 `WakeResult`。阶段只接收对应的当前等待，不重放原动作；重复、换模板之前或旧代次的结果不能误唤醒。推进中新增的等待或换后的图留到下次进入。应用仍负责生成异步请求和保存结果。

## 何时用

业务顺序只需确定先后时，用阶段或组就够。需要条件才能进入一个分支时，用组合控制流。跨帧的每实体动作使用 Behavior，传业务值或调用一次性回调则用[数据流](flows.md)。这些图可表达逻辑上的并行就绪；当前 ECS 执行器仍只支持串行。

## 继续阅读

- [阶段排序](schedules.md)、[默认 Behavior 挂载点](app.md)
- 用例：`crates/pi_ecs_schedule/tests/{stage_compose,behavior,stage_lifecycle}.rs`；公开入口：`crates/pi_ecs_schedule/src/{stage_compose,behavior,render_stage}.rs`。
