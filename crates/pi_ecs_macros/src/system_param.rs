//! 命名组合派生；参考 bevy_ecs_macros 0.17.2 lib.rs::derive_system_param。
use proc_macro::TokenStream;
#[path = "system_param_inner.rs"]
mod system_param_inner;
/// # 用途
/// 接收命名结构体派生输入 input，生成直接 unsafe impl SystemParam，不强制 NamedParam 包装。
/// input 保留类型/const 泛型和 where；首版恰好一个运行借用生命周期，最多八个字段，不支持忽略字段。
/// 每字段必须是已实现 SystemParam 的描述，其 Item 在重绑运行寿命后须等于该字段的实际类型。
/// Config/State/Pending 分别为字段关联类型元组；Item<'run> 是把结构体运行寿命替换为 'run 的自身。
/// initialize/prepare/declaration/ordering_access/begin/finish/unregister 均委托字段元组；
/// declaration 保持原 Together/Exclusive 树形，ordering_access 保留字段完整潜在访问，不从 prepare 结果反推。
/// fetch 先调用元组 fetch，再安全按字段重组，不漏 trait 必需方法。
/// 注销及初始化失败清理继承元组完整清偿契约，不生成遇 Err 提前跳过后续字段的清理逻辑。
/// begin/fetch 直接返回工作区/参数，生命周期错误直接 panic；不生成捕获、失败标记或展开时补调用 finish。
/// 可嵌套另一个派生参数结构体。直接 ParamSet 字段的描述与运行结果不同，首版拒绝；可作为系统的并列参数。
/// 不生成自定义 fetch 权限、生命周期 transmute、Send/Sync、默认业务值或提前提交；不得绕过 Item 类型等式。
/// 生成 unsafe impl 的安全理由是全部权限/生命周期行为委托现有合法字段参数，仅重组返回值。
/// crate 路径支持重命名；#[system_param(crate = path)] 覆盖 Schedule 路径，展开也须能解析 Core。
/// 未知/重复属性、enum/union、错误寿命和超限字段定位报错；失败不生成虚假实现。
/// 带自定义 Drop 的结果不得自动执行结构提交；与现有显式 finish 协议相同，panic 停止而非回滚。
/// 显式构建使用 NamedStruct<'static,...> 描述，函数接收 NamedStruct<'_,...>；static 描述不代表结果为 static。
pub(crate) fn derive_system_param(input: TokenStream) -> TokenStream {
    // 设计已确认：校验形状和路径 → 重绑字段并委托完整元组协议 → 重组短借值或返回原位诊断。
    system_param_inner::derive_system_param_inner(input)
}
