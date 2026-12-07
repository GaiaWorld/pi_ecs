# 运行第一个系统

从不带参数的系统开始，再给同一个程序加入组件、只读过滤查询和可变查询。三个阶段把「创建 → 更新 → 读取」写成明确的业务顺序。

## 怎么用

1. 先在 PRE_UPDATE 挂上 `hello`。它没有参数，宿主推进一次 Main，就会打印一次问候。
2. 加入 `Position` 和 `Moving` 组件以及 `spawn` 系统。暂不安装 `update` 时，`report` 用 `With<Moving>` 过滤并通过 `iter()` 只读，得到初始位置 2。
3. 在 UPDATE 安装 `update`。它用 `iter_mut()` 改位置；POST_UPDATE 的只读系统现在得到 5。下面是完成后的完整程序。

~~~rust
use pi_ecs::{
    app::defaults::{Main, POST_UPDATE, PRE_UPDATE, UPDATE},
    core::query_filter::With,
    prelude::*,
    schedule::{system::SystemId, system_builder::SystemBuilder},
};

#[derive(Component)]
struct Position(i32);
#[derive(Component)]
struct Moving;

fn hello() { println!("系统已启动"); }

type MovingEntity = (ComponentValue<Position>, ComponentValue<Moving>);
fn spawn(mut insert: Insert<'_, MovingEntity>) {
    // 一次性演示：初始 strong 留给 World 关闭时统一清理。
    insert.insert((ComponentValue(Position(2)), ComponentValue(Moving))).unwrap().forget();
}

fn update(mut query: Query<'_, &'static mut Position, With<Moving>>) {
    for mut position in query.iter_mut().unwrap() {
        position.0 += 3;
    }
}

fn report(query: Query<'_, &'static Position, With<Moving>>) {
    let positions: Vec<_> = query.iter().unwrap().map(|p| p.0).collect();
    println!("位置：{positions:?}");
}

fn main() -> Result<(), EcsError> {
    let mut app = App::new(World::new()?).map_err(|e| e.error)?;
    app.world_mut()?.register_component::<Position>(StoragePolicy::IndependentOnly)?;
    app.world_mut()?.register_component::<Moving>(StoragePolicy::IndependentOnly)?;
    app.install_default_schedules()?;
    let main = ScheduleLabel::of::<Main>();
    {
        let mut schedule = app.schedule_mut(main)?;
        schedule.stage_mut(PRE_UPDATE)?
            .add_system(SystemBuilder::new(hello).build(SystemId(3))?)
            .map_err(|e| e.error)?;
        schedule.stage_mut(PRE_UPDATE)?
            .add_system(SystemBuilder::new(spawn).build(SystemId(0))?)
            .map_err(|e| e.error)?;
        schedule.stage_mut(UPDATE)?
            .add_system(SystemBuilder::new(update).build(SystemId(1))?)
            .map_err(|e| e.error)?;
        schedule.stage_mut(POST_UPDATE)?
            .add_system(SystemBuilder::new(report).build(SystemId(2))?)
            .map_err(|e| e.error)?;
    }
    app.finish()?;
    app.run(main)?;
    app.close()
}
~~~

`SystemBuilder` 从函数签名获得系统参数的访问声明。`&'static mut Position` 是查询描述中的类型；取出的引用只活在本次借用内。`run(main)` 只推进一次，依次打印 `系统已启动` 和 `位置：[5]`。

## 继续阅读

- [组件、Bundle 与结构变更](components.md)、[查询与实体定位](queries.md)
- [Schedule、Stage 与系统顺序](schedules.md)
- 仓库示例：`examples/motion.rs`；默认阶段用例：`crates/pi_ecs_app/tests/defaults.rs`。
