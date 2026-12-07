# 查询过滤与系统参数派生

> **重要：这是设计结果，不会自动实现代码功能。只有用户主动、明确要求实现相应范围（例如“请按此设计实现”），才启动实现流程。**

实现根：本仓库。两个过程宏已注册，通过 `crates/pi_ecs_macros/src/query_filter.rs` 和 `crates/pi_ecs_macros/src/system_param.rs` 委托配对的实现。设计基线：`cargo check --workspace --all-targets --locked` 通过；落盘后 `cargo check -p pi_ecs_macros --locked` 与本地 `zcode-lint --workspace . --no-self-update -- -p pi_ecs_macros --locked` 通过。全工作区 zcode-lint 在设计前已因 `pi_ecs_storage`、`pi_ecs_command`、`pi_ecs_sim_time` 等非本轮路径的接线、壳文档及委托规则失败，用户已接受该既有基线，本轮以宏包定向检查为门槛。

## 需求与取舍

共享路径壳接线后，仓库根执行 `cargo test -p pi_ecs --doc --locked`，4 个文档测试通过，包含由 facade 展开 Component、Bundle、QueryData 的成功用法及既有负例。`Local` 与 `ParamSet` 壳中的旧待实现说明已对齐真实实现；仅调整注释。

用户希望在已公开的 Component、Bundle、QueryData 之外，补上 [Bevy ECS](https://docs.rs/bevy_ecs_macros/0.20.0/bevy_ecs_macros/) 对应的具名过滤和具名参数组合。通过 `pi_ecs::prelude` 使用两个派生，保留现有公开 trait 的同名类型导入；直接依赖子 crate 时也可从 `pi_ecs_macros` 导入。过程宏根只薄委托，不新增运行时类型、资源或调度协议。组件存储仍由 World 注册决定。

| 派生 | 公开用法 | 行为 |
| --- | --- | --- |
| `QueryFilter` | `#[derive(QueryFilter)] struct Moving(With<Velocity>, Without<Paused>);` | 字段按 AND 组合；字段可用显式 Or 或自定义过滤。空结构体不增加条件。 |
| `SystemParam` | `#[derive(SystemParam)] struct Step<'w> { config: Res<'w, Config>, count: Local<'w, u32> }` | 普通函数直接接收 `Step<'_>`；完整配置可 Default 时用 `SystemBuilder::new(step)`，或用 `SystemBuilder::with_config(step, (((), LocalConfig::new(0)),))`。外层元组对应函数参数，内层对应字段。 |

过滤构件从 `pi_ecs::core::query_filter` 导入，资源参数从 `pi_ecs::schedule::resource_param` 导入，Local 与 LocalConfig 从 `pi_ecs::schedule::local` 导入。实现时在宏包 `lib.rs` 注册 `#[proc_macro_derive(QueryFilter, attributes(query_filter))]` 和 `#[proc_macro_derive(SystemParam, attributes(system_param))]`，分别委托现有壳函数。在 facade `src/lib.rs` 的 prelude 重导出两个宏及 `core::query::QueryFilter`、`schedule::system_param::SystemParam` 两个同名 trait。

## 路径和组合边界

- 两个宏复用现有元组协议。QueryFilter 全部方法委托同一字段元组；宽结构按声明顺序嵌套，保留 OR 分支、动态过滤和访问声明。支持泛型和原有 where 子句。
- SystemParam 首版支持最多八个命名字段、恰好一个无边界的运行生命周期。支持适用的类型／const 泛型和 where 约束；重绑后不成立的约束由编译器拒绝。字段的静态参数描述确定 Config、State 和 Pending；要求 Item 等于重绑后的字段类型。委托同一元组的完整生命周期，再用字段名重组取参结果。派生结构可嵌套；ParamSet 描述和运行视图不是同一类型，不能作为直接派生字段，可通过现有手写 `SystemFunction` 适配，与派生参数并列传入同一系统，保留原有分时边界；不承诺普通函数适配器能自动从 `ParamSetItem` 推导 `ParamSet`。
- 路径默认解析 facade 或直接子 crate 并支持 Cargo 重命名。`#[query_filter(crate = path)]` 覆盖 Core 路径；`#[system_param(crate = path)]` 覆盖 Schedule 路径。SystemParam 展开同时引用 Core；直接依赖模式须能解析 Core（可通过直接的 Cargo 依赖或 facade），不改变 trait 签名来绕开这一前提。未知、重复及错放的辅助属性应报错。
- 首版不提供字段忽略、隐式注册、自定义默认配置或隐式权限放宽；存储、资源、命令、事件、标签和其他宏不在本轮。
- 路径共用 `derive_path.rs` 壳；配对芯单源实现。生成代码限定标准路径，并避开用户的生命周期、类型和 const 名；泛型参数上的辅助属性也要诊断。Core 缺失提示直接依赖 Core 或 facade，不建议未声明的属性。

## 验收

1. QueryFilter：下游只依赖 facade，可按具名过滤真实扫描；验证 OR、变化过滤、自定义动态过滤与普通元组一致；验证宽结构、泛型和错放属性。
2. SystemParam：下游用普通函数和显式字段配置执行，覆盖嵌套、Local 保持、资源访问、命令读取及与 ParamSet 并列；冲突组合在用户函数运行前拒绝。初始化失败保留原诊断并归还已取得资格；正常注销即使某成员报错也继续清偿并返回首个清偿诊断，用后续成员的可重领资格验证。即时 QueryAlter 不在 finish 重复发布。编译反例覆盖生命周期和 Item 形状，正例覆盖调用方同名标识符。
3. 验证实际公开导出及路径覆盖；运行宏包测试、受影响的集成测试和 Rust 文档测试，更新并运行中文手册示例。每项先验证真实调用，再扩大公开面。

## 最近轻审

独立设计复审已放行（`155a8a52-e59a-472a-bc40-60004a479cc8`）。复审核对了 `ParamSetItem::p0/p1` 的失败边界：用户函数已开始，成员取参失败中断本次调用，不交付成员、不补跑 `finish`，也不回滚此前已发布操作。

首次实现审查发现两处名称解析问题：`bool` 可被调用方类型名遮蔽，裸 const 实参可被当成类型。新增下游用例在修复前复现两处 E0747 和一处 E0308；限定原生类型并为 const 实参加花括号后，9 项派生集成测试通过。动态过滤测试也验证了自定义过滤能排除内置变化过滤会匹配的实体。

修复后，宏包定向 zcode-lint、6 项宏包单测及 14 项文档测试均通过。中文手册 20 页的目录与链接、8 个 Rust 程序通过；[综合示例](../../book/src/ecs-guide.md)使用两个新派生，输出 `总分：1` 和 `总分：3`。三个工作区外的 Cargo 项目均通过 `cargo run --offline`（以仓库锁文件为依赖版本起点）：仅依赖 `pi_ecs`、将 `pi_ecs` 重命名、直接依赖重命名的 Core/Schedule/Macros 子 crate；第三种还验证了两个显式路径覆盖。

独立实现复审已放行（`8d90bcf8-9799-462e-9e5f-4635fa857ebb`）：上轮四项发现均已关闭，无新增阻塞；复审独立复跑宏包定向 zcode-lint 通过。
