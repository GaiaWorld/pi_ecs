# 类型化命令与模拟时间

用类型化队列让生产者把业务消息交给唯一消费者。定时与取消由应用自己的模拟时钟和定时器处理。

## 怎么用

1. 通过 `World::register_command::<C>` 或构建期 `WorldConfig::register_command::<C>` 选择 `CommandCapacity`。命令类型来自 `pi_ecs_command::command`；外部工程直接引用时需加该子 crate 的依赖。
2. `World::command_sender::<C>` 获得发送端，`send(payload)` 成功即入队。App 可用 `post` 向已登记队列投递。队列满或关闭时发送失败会交回原 payload。
3. 宿主调用 `World::command_receiver::<C>()` 领取 `CommandReceiver<C>`；系统函数直接写 `mut inbox: CommandRead<'_, C>`，由框架管理长期接收资格。二者不能同时占用同一队列的资格。`read()` 固定可见上界；`next()` 取走一项并转移所有权。无业务确认或自动重试，未迭代项留到下批。Receiver 释放资格不清空队列。

### 发送并消费队列消息

下面使用独立命令服务演示同一套队列语义；World 内使用前述登记和句柄入口。

若从外部项目复制本章示例，在 Cargo.toml 的 `[dependencies]` 下加入以下条目，按实际位置调整路径：

~~~toml
pi_ecs = { path = "../pi_ecs" }
pi_ecs_command = { path = "../pi_ecs/crates/pi_ecs_command" }
~~~

~~~rust
use pi_ecs_command::command::{CommandCapacity, CommandHub};

fn main() {
    let mut hub = CommandHub::new().unwrap();
    hub.register::<String>(CommandCapacity::Unbounded).unwrap();
    let sender = hub.sender::<String>().unwrap();
    let mut receiver = hub.receiver::<String>().unwrap();

    assert!(sender.send("第一条".to_owned()).is_ok());
    {
        let mut batch = receiver.read().unwrap();
        assert!(sender.send("下一批".to_owned()).is_ok());
        assert_eq!(batch.next().as_deref(), Some("第一条"));
        assert!(batch.next().is_none());
    }
    assert_eq!(receiver.read().unwrap().next().as_deref(), Some("下一批"));
    hub.close();
}
~~~

## 按模拟节拍定时

~~~rust
use pi_ecs::sim_time::{SimClock, SimDuration, SimInstant, Timer};
use pi_ecs_command::command::{CommandCapacity, CommandHub};
use std::num::NonZeroUsize;

fn main() {
    let start = SimInstant::from_ticks(20);
    let mut clock = SimClock::new(start);
    let mut timer = Timer::<&'static str, 8, 4, 1>::new(start.ticks());
    let delay = SimDuration::from_ticks(2);
    let deadline = clock.now().checked_add(delay).expect("截止时刻溢出");
    let canceled = timer.schedule_at(deadline.ticks(), "取消");
    timer.schedule_at(deadline.ticks(), "就绪");
    assert_eq!(timer.cancel(canceled), Some("取消"));
    assert_eq!(timer.pop(clock.now().ticks()), None);

    let mut hub = CommandHub::new().unwrap();
    hub.register::<&'static str>(CommandCapacity::Bounded(NonZeroUsize::new(1).unwrap())).unwrap();
    let sender = hub.sender::<&'static str>().unwrap();
    let mut receiver = hub.receiver::<&'static str>().unwrap();
    assert!(sender.send("占位").is_ok());

    clock.advance_by(delay).expect("模拟时钟溢出");
    let due = timer.pop(clock.now().ticks()).unwrap();
    let rejected = sender.send(due).err().expect("队列应已满");
    assert_eq!(receiver.read().unwrap().next(), Some("占位"));
    assert!(sender.send(rejected.command).is_ok());
    assert_eq!(receiver.read().unwrap().next(), Some("就绪"));
    hub.close();
}
~~~

应用决定每次推进多少节拍，可把时钟和定时器放入 Local 或资源。计算截止点的 `checked_add` 和推进的 `advance_by` 都可能因溢出返回 None；推进失败不改变时钟。到期值一经 `pop` 就离开定时器；拒绝投递时，由应用接回 `CommandSendError::command`，决定重试、保留或丢弃。模拟时钟独立于 World 的 ChangeTick 和宿主帧间预算。执行结构变更要在消费系统使用 `Insert` 或 `QueryAlter`。

## 继续阅读

- [系统端口、阶段入口与帧间派发](flows.md)
- 可复现用例：`crates/pi_ecs_command/tests/commands.rs`、`crates/pi_ecs_sim_time/tests/sim_time.rs`。
