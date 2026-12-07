# pi_ecs 中文使用指南

pi_ecs 是 Rust 的实体组件系统（Entity Component System，ECS）。把数据拆成组件，用查询找出具有所需组件的实体，再让系统批量处理这些数据。宿主决定何时推进、执行哪个调度以及何时关闭 World。

| 概念 | 一句话 |
| --- | --- |
| World | 容纳实体、组件、资源、类型登记和运行状态。 |
| Entity | World 内的代际键；保活由单独的强引用责任管理。 |
| Component | 绑定到实体的数据或标记。 |
| Query | 声明需要的数据、读写权限和过滤条件。 |
| Resource | 不挂在某个实体上的 World 数据；也有按生产者分槽的多例资源。 |
| System | 由框架绑定参数并调用的函数或适配器。 |
| Schedule / Stage | 命名的调度及其阶段；阶段内可以按访问声明或显式关系排序。 |

第一次使用从[快速开始](getting-started.md)进入，再[运行第一个系统](first-system.md)。移植 Bevy 项目时先看[专题对照](bevy.md)；按模块查阅请看 [API 索引](api.md)。

本书针对本仓库的 pi_ecs 0.1.0 工作区。示例中的 Rust 类型和函数名保持原样，讲解使用中文。
