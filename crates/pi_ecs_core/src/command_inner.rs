//! World 命令适配芯；仅调用命令包的服务壳，不引用其他芯。
#[cfg(test)]
mod rc_host_command_tests {
    use crate::world::World;
    use pi_ecs_command::command::{CommandCapacity, SimulationTick};
    // Seam: World 命令登记、阶段前消费资格和定时可见性。
    #[test]
    fn rc_host_command_gates_capacity_and_simulation_time() {
        let mut world = World::new().unwrap();
        world
            .register_command::<u32>(CommandCapacity::Bounded(
                std::num::NonZeroUsize::new(2).unwrap(),
            ))
            .unwrap();
        world
            .register_command::<u32>(CommandCapacity::Bounded(
                std::num::NonZeroUsize::new(2).unwrap(),
            ))
            .unwrap();
        assert!(world
            .register_command::<u32>(CommandCapacity::Unbounded)
            .is_err());
        let sender = world.command_sender::<u32>().unwrap();
        assert!(sender.schedule_at(SimulationTick(3), 7).is_ok());
        world.finish_registration().unwrap();
        let mut receiver = world.command_receiver::<u32>().unwrap();
        assert!(world.command_receiver::<u32>().is_err());
        assert_eq!(receiver.read().unwrap().next(), None);
        world
            .schedule_scope(|world| {
                assert!(world
                    .register_command::<u64>(CommandCapacity::Unbounded)
                    .is_err());
                assert!(world.command_receiver::<u32>().is_err());
                assert!(world.advance_command_time(SimulationTick(3)).is_err());
                Ok(())
            })
            .unwrap();
        world.advance_command_time(SimulationTick(2)).unwrap();
        assert_eq!(receiver.read().unwrap().next(), None);
        assert!(world.advance_command_time(SimulationTick(1)).is_err());
        world.advance_command_time(SimulationTick(3)).unwrap();
        assert_eq!(receiver.read().unwrap().collect::<Vec<_>>(), [7]);
        drop(receiver);
        assert!(world.command_receiver::<u32>().is_ok());
        world.close().unwrap();
        assert!(world
            .register_command::<u32>(CommandCapacity::Bounded(
                std::num::NonZeroUsize::new(2).unwrap()
            ))
            .is_err());
        assert!(world.command_receiver::<u32>().is_err());
        assert!(world.advance_command_time(SimulationTick(4)).is_err());
        assert_eq!(sender.send(11).unwrap_err().command, 11);
    }
}
use crate::world::World;
use pi_ecs_command::command::*;
use pi_ecs_types::error::EcsError;
fn host_idle(world: &World) -> Result<(), EcsError> {
    let allowed = {
        let mode = world.access.mode.get();
        let idle = matches!(mode, crate::world::AccessMode::Idle);
        idle && world.shutdown == crate::shutdown::ShutdownState::Open
    };
    if !allowed {
        return Err(pi_ecs_types::error::classified_error(
            pi_ecs_types::error::ErrorKind::InvalidState,
            "命令宿主入口要求未关闭的 Idle World",
        ));
    }
    Ok(())
}
impl World {
    pub(crate) fn command_register_inner<C: Send + 'static>(
        _world: &mut World,
        _capacity: CommandCapacity,
    ) -> Result<(), EcsError> {
        host_idle(_world)?;
        _world.commands.register::<C>(_capacity)
    }
}
impl World {
    pub(crate) fn command_sender_inner<C: Send + 'static>(
        world: &World,
    ) -> Result<CommandSender<C>, EcsError> {
        world.commands.sender::<C>()
    }
}
impl World {
    pub(crate) fn command_receiver_inner<C: Send + 'static>(
        _world: &mut World,
    ) -> Result<CommandReceiver<C>, EcsError> {
        host_idle(_world)?;
        _world.commands.receiver::<C>()
    }
}
impl World {
    pub(crate) fn command_advance_inner(
        _world: &mut World,
        _now: SimulationTick,
    ) -> Result<(), EcsError> {
        host_idle(_world)?;
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            _world.commands.advance(_now)
        }));
        match result {
            Ok(result) => {
                result?;
                _world.simulation_tick = _now;
                Ok(())
            }
            Err(payload) => {
                _world.access.stop();
                std::panic::resume_unwind(payload)
            }
        }
    }
}
impl crate::world::World {
    pub(super) fn command_queue_status_inner<C: Send + 'static>(
        &self,
    ) -> Result<super::CommandQueueStatus, pi_ecs_types::error::EcsError> {
        self.commands.queue_status::<C>()
    }
}
