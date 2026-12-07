//! 命名过滤派生设计，参考 Bevy 0.17.2 QueryFilter 派生。
use proc_macro::TokenStream;
#[path = "query_filter_inner.rs"]
mod query_filter_inner;
/// # 用途
/// 接收结构体派生输入 input；字段必须各自实现 QueryFilter，按声明顺序 AND 组合。
/// 复用字段元组的 State/FetchState/Fetch 和全部方法，IS_ARCHETYPAL 为字段标记合取。
/// 嵌套组合保留 Or/AND 边界；不构造字段业务值、不开放可写过滤、不以变化条件证明互斥。
/// 保留泛型/where/span，支持重命名路径及 #[query_filter(crate = path)]；未知属性定位报错。
/// 空结构等价 ()，大于八字段使用嵌套元组降低适配层数限制，不添加运行期管理器。
/// 失败输出带原位置的编译诊断，不在编译期登记组件或运行过滤。
pub(crate) fn derive_query_filter(input: TokenStream) -> TokenStream {
    // 设计已确认：解析输入并拒绝非法目标及属性 → 使用同一字段元组委托过滤协议 → 返回展开或原位诊断。
    query_filter_inner::derive_inner(input)
}
