# 综合教程：回合计分

把启动、组件、查询、资源、Local 和调度连成一个小程序：启动时建立两名队员，每回合为一名仍参赛的队员计分，再更新累计结果。这对应 Bevy 的 [ECS Guide](https://github.com/bevyengine/bevy/blob/v0.20.0/examples/ecs/ecs_guide.rs) 所用的「完整回合程序」写法。

## 怎么用

- 组件描述队员的分数和参赛标记；资源保存跨系统共享的总分。
- Startup 创建队员；Main 的 UPDATE 改分，POST_UPDATE 重新汇总。Local 为计分系统私有，记录它已运行多少回合。
- 由宿主调用一轮 Startup，随后推进到两回合上限。例子结束时总分应为 3。

~~~rust
use pi_ecs::{
    app::defaults::{Main, Startup, POST_UPDATE, STARTUP, UPDATE},
    core::query_filter::With,
    prelude::*,
    schedule::{
        local::Local,
        resource_param::{Res, ResMut},
        system::SystemId,
        system_builder::SystemBuilder,
    },
};

#[derive(Component)]
struct Score(u32);
#[derive(Component)]
struct Active;
struct Total(u32);

type Starter = (ComponentValue<Score>, ComponentValue<Active>);
// 两份初始 strong 由本示例的整体关闭清偿。结构写分别在两个系统内声明。
fn seed_active(mut active: Insert<'_, Starter>) {
    active.insert((ComponentValue(Score(0)), ComponentValue(Active))).unwrap().forget();
}

fn seed_reserve(mut reserve: Insert<'_, ComponentValue<Score>>) {
    reserve.insert(ComponentValue(Score(0))).unwrap().forget();
}

#[derive(QueryFilter)]
struct ActiveScores(With<Active>);

#[derive(SystemParam)]
struct Award<'w> {
    scores: Query<'w, &'static mut Score, ActiveScores>,
    turn: Local<'w, u32>,
}

fn award(mut params: Award<'_>) {
    *params.turn += 1;
    for mut score in params.scores.iter_mut().unwrap() {
        score.0 += *params.turn;
    }
}

fn tally(scores: Query<'_, &'static Score>, mut total: ResMut<'_, Total>) {
    total.0 = scores.iter().unwrap().map(|score| score.0).sum();
}

fn announce(total: Res<'_, Total>) {
    println!("总分：{}", total.0);
}

fn main() -> Result<(), EcsError> {
    let mut app = App::new(World::new()?).map_err(|e| e.error)?;
    {
        let mut world = app.world_mut()?;
        let score = world.register_component::<Score>(StoragePolicy::TableEligible)?;
        world.register_component::<Active>(StoragePolicy::IndependentOnly)?;
        world.register_table(&[score])?;
        world.register_resource::<Total>()?;
    }
    app.install_default_schedules()?;
    let startup = ScheduleLabel::of::<Startup>();
    let main = ScheduleLabel::of::<Main>();
    app.schedule_mut(startup)?.stage_mut(STARTUP)?
        .add_system(SystemBuilder::new(seed_active).build(SystemId(0))?).map_err(|e| e.error)?;
    app.schedule_mut(startup)?.stage_mut(STARTUP)?
        .add_system(SystemBuilder::new(seed_reserve).build(SystemId(4))?).map_err(|e| e.error)?;
    let mut schedule = app.schedule_mut(main)?;
    schedule.stage_mut(UPDATE)?
        .add_system(SystemBuilder::new(award).build(SystemId(1))?).map_err(|e| e.error)?;
    let mut post = schedule.stage_mut(POST_UPDATE)?;
    let tally = post.add_system(SystemBuilder::new(tally).build(SystemId(2))?).map_err(|e| e.error)?;
    let announce = post.add_system(SystemBuilder::new(announce).build(SystemId(3))?).map_err(|e| e.error)?;
    post.before(tally, announce);
    app.finish()?;
    app.insert_resource(Total(0))?;
    app.run(startup)?;
    for _ in 0..2 {
        app.run(main)?;
    }
    app.close()
}
~~~

打印 `总分：1` 与 `总分：3`。同一 POST_UPDATE 用 `before` 明确规定汇总先于输出；更新与汇总之间的业务顺序由两个阶段保证。

`ActiveScores` 为过滤条件取了一个名字。`Award` 把可写查询和记住回合号的 `Local` 组合为一个参数，`SystemBuilder::new(award)` 使用两个字段的默认配置。

## 把 Bevy 示例扩展到本程序

| Bevy ECS Guide 中的教学点 | pi_ecs 中如何表达 |
| --- | --- |
| 回合中新增玩家 | 用预先登记的 `Insert` 系统接收[端口输入](flows.md)或消费业务队列；创建后在相应阶段可见，不必重跑 Startup。 |
| 选择延迟命令或独占 World | 系统内用 `Insert`、`QueryAlter` 即时操作；宿主独占 World 时用 `entity_scope`。类型化队列只负责交付请求。 |
| 用系统集组织回合 | 阶段间用显式顺序；同一阶段用 `before` 或 `SystemGroup` 配合 `group_after`，为多个插件里的系统规定先后。 |
| 用退出消息结束运行 | 本例由宿主达到回合数后关闭。也可让系统设置退出资源，宿主在两次推进之间检查；没有与 Bevy AppExit 等价的自动 runner。 |

## 继续阅读

- [资源与本地状态](resources.md)、[查询](queries.md)、[阶段排序](schedules.md)
- [可独立运行的仓库示例](examples.md)
