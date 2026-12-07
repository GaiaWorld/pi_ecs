# Schedule、Stage 与系统顺序

用 Schedule 表达一轮工作，用 Stage 划分阶段。阶段之间按选定顺序执行，阶段内部根据配置和访问声明决定顺序。

## 怎么用

1. 创建 `Schedule`，加入 `Executor::new(ExecutionMode::Serial)`。创建 `SystemStage::new(StageId, executor_id)`，登记系统，再把阶段交给 Schedule。
2. 由宿主用 `Schedule::run` 驱动同一个 World；交给 App 时，使用 `ScheduleLabel::of::<Tag>()` 安装和调用。需要在一轮选定阶段序列时看 `run_stages`。
3. 业务先后用分阶段、显式关系（`before` / `after`）、系统组或 `chain` 表达。组的边只在同阶段生效；未声明组或显式成环会被拒绝。

### 独立运行 Schedule

直接传入已冻结的 `&mut World`。停止使用调度时，在所属 World 静止点用 `unregister` 清偿参数登记，再关闭 World。

~~~rust
use pi_ecs::{
    prelude::*,
    schedule::{
        executor::{ExecutionMode, Executor},
        resource_param::ResMut,
    },
};

struct Count(u32);
fn increment(mut count: ResMut<'_, Count>) {
    count.0 += 1;
}

fn main() -> Result<(), EcsError> {
    let mut world = World::new()?;
    world.register_resource::<Count>()?;
    world.finish_registration()?;
    world.insert_resource(Count(0))?;

    let mut schedule = Schedule::new();
    let executor = schedule.add_executor(Executor::new(ExecutionMode::Serial)?)?;
    let mut stage = SystemStage::new(StageId(0), executor);
    stage.add_system(increment)
        .map_err(|e| e.error)?;
    schedule.add_stage(stage).map_err(|e| e.error)?;
    schedule.run(&mut world)?;
    world.read_scope(|pin| assert_eq!(pin.resource::<Count>().unwrap().0, 1))?;
    schedule.unregister(&mut world)?;
    world.close()
}
~~~

程序会确认一轮之后计数为 1，然后正常退出。`add_system` 返回的槽位可直接用来排序。若宿主稍后只想注销这一个系统，可在阶段或配置视图上用 `system_id_at(slot)` 找到其 ID，再调用宿主的 `unregister_system`。

## 阶段内发生什么

普通阶段初始化活动系统及跟踪需求，再用防冲突的计划派发。对实际重叠的访问可推导写者先于读者；即时 Insert 和 Alter 的发布也参与匹配与排序。后启动的系统重新绑定实际查询范围，已经选定的顺序不会因为新增原型而重排。没有控制流组合的普通路径遇到依赖环时按登记顺序回退；带控制流的组合若无法满足自动边则报错。不要用回退融合本来就需要明确先后的业务逻辑。

当前仅有串行执行，Parallel 配置直接拒绝。波次是计划中的兼容集合；同波次不意味着多线程。`SystemStage::set_write_policy` 可选择排序策略：默认 `StageWritePolicy::Concurrent` 允许已证明兼容的写者同波次规划；`Ordered` 在没有更优先的业务依赖时，为共享通知流、物理表或 Insert 出生域的相应写者增加登记顺序。

维护由各阶段负责：普通 `SystemStage`、原生图驱动的 `SystemStage` 和 `BehaviorStage` 成功结束时执行销毁收束；`RenderStage` 只调用应用的执行回调。Schedule 不额外为每种阶段统一补一次收束。阶段失败时不回滚已发布修改，也不继续正常推进后续阶段。

## 继续阅读

- [App 与插件](app.md)、[控制流与实体行为](graphs.md)
- 用例：`crates/pi_ecs_schedule/tests/{stage_plan_api,stage_compose,stage_lifecycle}.rs`、`examples/motion.rs`。
