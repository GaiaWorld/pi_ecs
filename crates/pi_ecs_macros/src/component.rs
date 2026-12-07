//! 普通组件的派生入口。
use proc_macro::TokenStream;
#[path = "component_inner.rs"]
mod component_inner;
/// 普通组件派生入口；input 是完整 derive 输入，不读取 World、不登记组件、不生成编号。
/// 支持结构体、枚举和联合体；保留泛型与 where 子句，约束 Self 满足 Component 的超 trait 要求。
/// 展开只实现 Component，type Access = PlainAccess；不推导 Clone/Default/Send/Sync 或存储/恢复能力。
/// 编译器检查类型是否满足 static，不能删掉生命周期参数或擅自给所有字段添加 Component 约束。
/// 框架内置组件继续手写专用策略，不通过该宏重选策略；重复 impl 由编译器拒绝。
/// 路径解析支持 facade pi_ecs 与直接 core 依赖及 Cargo 重命名；歧义允许显式 #[component(crate = path)]。
/// 首版 component 属性仅支持 crate，重复/未知键或错误位置输出带原 span 的 compile_error，不静默忽略。
/// 错误输入生成编译诊断。
pub(crate) fn derive_component(input: TokenStream) -> TokenStream {
    component_inner::derive_component_inner(input)
}
