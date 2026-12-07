//! 物理存储壳；不依赖 World、组件访问策略或逻辑注册表。
pub mod archetype;
pub mod column;
mod domain_arrays;
mod entity_columns;
pub mod entity_store;
pub mod independent_storage;
pub mod ptr;
pub mod raw_arr;
pub mod raw_vec_deque;
pub mod removed_notice_buffer;
mod compact;
pub mod storage;
pub mod table;
