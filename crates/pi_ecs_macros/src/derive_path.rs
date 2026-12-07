//! 派生宏共享的辅助属性和 Cargo 路径解析入口。
#[path = "derive_path_inner.rs"]
mod derive_path_inner;

/// # 用途
/// attrs 是不允许出现 helper 的位置上的属性；命中时返回保留原位置的诊断。
pub(crate) fn reject_attributes(attrs: &[syn::Attribute], helper: &str) -> syn::Result<()> {
    derive_path_inner::reject_attributes(attrs, helper)
}

/// # 用途
/// input 提供属性和诊断位置；helper 为容器辅助属性名，direct 为直接依赖名。
/// facade_module 指定 facade 回退的模块；显式覆盖优先。无可用路径或属性无效时返回诊断。
pub(crate) fn crate_path(
    input: &syn::DeriveInput,
    helper: &str,
    direct: &str,
    facade_module: Option<&str>,
) -> syn::Result<proc_macro2::TokenStream> {
    derive_path_inner::crate_path(input, helper, direct, facade_module)
}
