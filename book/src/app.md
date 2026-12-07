# App、插件与宿主循环

App 拥有 World，统一配置插件、调度和帧间入口。宿主负责调用推进和关闭接口。

## 怎么用

| 顺序 | API | 做什么 |
| --- | --- | --- |
| 1 | `App::new(world)` | 接管符合条件的 World；`InstallError<World>` 在拒绝时交还输入。 |
| 2 | `world_mut`、`add_schedule`、`add_plugin` | 构建期登记类型和组装调度；`world_mut` 给受限的 `WorldConfig`。 |
| 3 | `finish` | 执行插件收尾、验证配置、冻结登记；不运行系统。 |
| 4 | `run(label)` 或 `run_stages` | 显式推进一次，系统长期状态保留。 |
| 5 | `close` | 清偿系统登记、释放调度和插件，再关闭 World。 |

空白 App 不自动安装阶段。需要通用插件挂载点时，在相关插件之前调用 `install_default_schedules`。`Startup` 是独立标签，由宿主决定何时运行；`Main` 顺序为 PreInput → Input → PostInput → Behavior → PreUpdate → Update → PostUpdate。Behavior 挂载点用 `behavior_stage_mut`，其他默认挂载点用 `stage_mut`。

## 插件模式

插件实现 `Plugin::build`，安装时立即运行；可以在 build 中安装子插件，也可用 `require_plugin::<T>()` 检查显式依赖。具体类型仅安装一次。可选 `Plugin::finish` 在 App 收尾时完成跨插件连接，不用于每帧更新。第三方插件可以用公开标记类型和 `SystemGroup::of::<T>()` 约定同一阶段的挂载顺序。

## 继续阅读

- [使用默认调度的程序](first-system.md)、[宿主帧间派发](flows.md)
- 用例：`crates/pi_ecs_app/tests/{defaults,inter_frame}.rs`；API：`crates/pi_ecs_app/src/{app,plugin,defaults}.rs`。
