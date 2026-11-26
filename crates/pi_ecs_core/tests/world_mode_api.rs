//! 宿主访问统一要求独占 World 借用。
use pi_ecs_core::world::{World, WorldPin, WorldWrite};
use pi_ecs_types::error::EcsError;

#[test]
fn pin_and_write_require_mut_world() {
    fn assert_pin(_: for<'a> fn(&'a mut World) -> Result<WorldPin<'a>, EcsError>) {}
    fn assert_write(_: for<'a> fn(&'a mut World) -> Result<WorldWrite<'a>, EcsError>) {}
    assert_pin(World::pin);
    assert_write(World::write);
}
