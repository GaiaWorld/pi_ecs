# 系统端口、阶段入口与帧间派发

系统可以在同一个数据流图里交接拥有型业务值。选择阶段入口还是帧间图，取决于这件事要在普通阶段前运行，还是由宿主在两次推进之间启动。

## 怎么用

1. 使用 `PortFunction` 配合 `SystemBuilder` 和 `PortSignature`，将 I/O 与普通系统参数分开。`UnitInput` 无业务输入；`OwnedInput<T>` 移交值；`SharedInput<T>` 短借值。输出 `Some(value)` 触发后继，`None` 不触发；批次例如 `Vec<T>` 只交付一次，不拆成多次调用。
2. 在 `SystemFlow` 注册带端口的系统。同一生产者的输出可以供多个共享消费者，或供唯一拥有消费者。多个生产者争用同一个输入、多个拥有消费者、混用两种消费方式或形成触发环都会被拒绝。同类型输出若没有对应输入，不会因生产者数被拒绝。用不同业务类型消除歧义。访问边只限制顺序，不触发运行。
3. 阶段入口用 `set_entry_flow` 安装，入口结束后运行普通主体。只接受构建中的未绑定图，该图不能配置帧间队列或通知路由。可以用一个单位输入轮询器取出到期批次，交给回调系统；重复进入阶段会重新轮询而不会隐式重放旧批次。

## 由宿主驱动帧间派发

| 场景 | 入口 | 运行方式 |
| --- | --- | --- |
| 直接执行一个已注册目标 | `App::dispatch`、`InterFrameTarget<I>` | 空闲时同步派发拥有型输入；克隆句柄仍指向同一实例。已绑定队列的目标不能直接派发，也不能由通知启动。 |
| 消费异步完成消息 | `bind_queue`、`App::post`、`App::run_next_ready` | 使用已有命令队列；回调只投递拥有型消息，不借用 World |
| 响应组件生命周期 | `wake_on`、`NoticeRoute` | 当前帧间轮次发布匹配通知时，唤醒单位输入目标 |

`run_next_ready(FrameBudget { now, frame_at, reserve })` 每次最多启动一轮：按优先级择队，同级按绑定顺序，队内保持原顺序。`Ran` 表示已完成一轮；`Idle` 表示没有可运行队列；`YieldToFrame` 表示靠近帧期限而保留消息。预算只决定是否启动，不中途抢占。宿主仍须显式调用帧调度。

通知路由不独立启动一轮。宿主可用 `dispatch` 直接启动已登记目标，也可用 `run_next_ready` 从已绑定的就绪队列选择入口。轮次开始时跳过已有通知，包括先前普通帧产生的记录。轮次内新发布的通知可以传播，销毁屏障新产生的 Removed 还能启动本轮第二段。要跨轮消费历史，使用有独立积压游标的[生命周期 Reader](changes.md)。

## 示例：在帧间消费一条消息

帧间队列例子依赖 `pi_ecs` 与 `pi_ecs_command`，见[依赖写法](commands.md#发送并消费队列消息)。它验证让行时不消费，预算充足时消费一次。

~~~rust
use pi_ecs::{prelude::*, schedule::{
    inter_frame::{FrameBudget, ReadyRun}, system_builder::SystemBuilder,
}};
use pi_ecs_command::command::{CommandCapacity, CommandRead};
use std::{cell::Cell, rc::Rc, time::{Duration, Instant}};

fn main() -> Result<(), EcsError> {
    let mut app = App::new(World::new()?).map_err(|e| e.error)?;
    app.world_mut()?.register_command::<u32>(CommandCapacity::Unbounded)?;
    let result = Rc::new(Cell::new(0));
    let seen = result.clone();
    let queued_target = {
        let mut flow = app.inter_frame_mut()?;
        let target = flow.register(SystemBuilder::new(move |mut inbox: CommandRead<'_, u32>| {
            for n in inbox.read().unwrap() {
                seen.set(seen.get() + n);
            }
        }))?;
        flow.bind_queue::<u32>(&target)?;
        target
    };
    app.finish()?;
    assert!(app.dispatch(&queued_target, ()).is_err());
    assert!(app.post(7u32).is_ok());
    let now = Instant::now();
    assert_eq!(app.run_next_ready(FrameBudget {
        now, frame_at: now, reserve: Duration::ZERO,
    })?, ReadyRun::YieldToFrame);
    assert_eq!(result.get(), 0);
    assert_eq!(app.run_next_ready(FrameBudget {
        now, frame_at: now + Duration::from_secs(1), reserve: Duration::ZERO,
    })?, ReadyRun::Ran);
    assert_eq!(result.get(), 7);
    app.close()
}
~~~

## 继续阅读

- [类型化命令与模拟时间](commands.md)、[控制流与实体行为](graphs.md)
- 端到端用例：`crates/pi_ecs_schedule/tests/inter_frame.rs`（整批回调、通知传播）；`crates/pi_ecs_app/tests/inter_frame.rs`（按优先级派发、让行、异步完成）。
