//! 独立存储后端的外部签名验收；构造已可创建空后端。
use pi_ecs_storage::independent_storage::IndependentStorage;
use pi_ecs_types::component::ComponentId;
use pi_ecs_types::error::EcsError;
use std::alloc::Layout;

fn assert_constructor(_: fn(ComponentId, Layout) -> Result<IndependentStorage, EcsError>) {}

#[test]
fn independent_backend_surface_is_frozen() {
    assert_constructor(IndependentStorage::new);
}
