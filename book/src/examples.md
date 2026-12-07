# 示例集

从仓库根目录运行。每个例子先说明任务和可观察结果，再给命令与源码位置。

## 独立程序

| 示例 | 运行命令 | 可观察结果 | 源码 |
| --- | --- | --- | --- |
| 向三个人问好 | `cargo run --locked --example hello_people` | 逐行打印三个名字 | `examples/hello_people/main.rs` |
| 用具名查询读位置和可选速度 | `cargo run --locked --example motion` | 两条位置记录：`position=4 next=4`、`position=10 next=13` | `examples/motion.rs` |

## 可复现专题

| 任务 | 运行命令 | 观察点 |
| --- | --- | --- |
| 宿主作用域、查询重绑、结构编辑 | `cargo test --locked -p pi_ecs_core --test entity_scope_api` | 原型变化后同一查询状态可重绑，失活键在收束后不再定位 |
| 资源、本地状态、ParamSet、通知 | `cargo test --locked -p pi_ecs_schedule --test system_params` | 分时访问、独立读者游标和可选资源 |
| 多例生产者 | `cargo test --locked -p pi_ecs_schedule --test multi_resource_producers` | 每个生产者有独立槽，注销后按身份重绑 |
| 同阶段即时结构写 | `cargo test --locked -p pi_ecs_schedule --test insert --test query_alter` | 读者看到先行发布，不用执行延迟队列 |
| 插件与默认阶段 | `cargo test --locked -p pi_ecs_app --test defaults` | 按阶段顺序运行，跨插件的组约束生效 |
| 条件、分支和每实体等待 | `cargo test --locked -p pi_ecs_schedule --test stage_compose --test behavior` | 只执行选中分支，迟到结果不能唤醒新等待 |
| 类型化队列和定时 | `cargo test --locked -p pi_ecs_command --test commands` 与 `cargo test --locked -p pi_ecs_sim_time --test sim_time` | 两个独立服务分别验证容量及批次、到期和取消 |
| 批次端口、帧间让行与优先级 | `cargo test --locked -p pi_ecs_schedule -p pi_ecs_app --test inter_frame` | 批次先于主体；让行不消费消息 |
| 存储压实和外部查询协议 | `cargo test --locked -p pi_ecs_storage --test maintenance` 与 `cargo test --locked -p pi_ecs_core --test custom_fetch_api` | 整理后数据和索引一致；自定义查询能按授权绑定 |

### 精确复现：调度边界

~~~sh
cargo test --locked -p pi_ecs_schedule --test inter_frame dispatch_barrier_routes_removed_then_propagates_output_and_added
cargo test --locked -p pi_ecs_schedule --test inter_frame schedule_runs_whole_due_batch_before_its_stage_and_reuses_entry_on_repeat
cargo test --locked -p pi_ecs_app --test inter_frame app_yields_then_runs_one_ready_queue_by_priority_and_binding_order
cargo test --locked -p pi_ecs_schedule --test behavior graph_stage_rechecks_conditions_and_runs_only_the_selected_arm
~~~

这四条依次验证销毁屏障的新通知、阶段入口的整批交付和重复进入、帧间优先级与让行，以及原生普通图的条件分支。

## 继续阅读

- [快速开始](getting-started.md)、[第一个系统](first-system.md)
- [官网 6 项示例对应表](bevy.md#官方-ecs-示例对应表)、[固定版 35 项 GitHub 示例对应表](bevy.md#固定版-github-示例对应表)
