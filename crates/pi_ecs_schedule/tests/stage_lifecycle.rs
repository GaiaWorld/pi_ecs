use pi_ecs_core::world::World;
use pi_ecs_schedule::{
    schedule::Schedule,
    stage::{Stage, StageId, StageRun, StageTeardown},
};
use pi_ecs_types::error::{classified_error, EcsError, ErrorKind};
use std::{cell::Cell, rc::Rc};

struct StageProbe {
    runs: Rc<Cell<u32>>,
    releases: Rc<Cell<u32>>,
}

impl Stage for StageProbe {
    fn validate_configuration(&self) -> Result<(), EcsError> {
        Ok(())
    }
    fn validate_install(&self) -> Result<(), EcsError> {
        Ok(())
    }
    fn run(&mut self, _: &mut StageRun<'_>) -> Result<(), EcsError> {
        self.runs.set(self.runs.get() + 1);
        Ok(())
    }
    fn release_world(&mut self, _: &mut StageTeardown<'_>) -> Result<(), EcsError> {
        self.releases.set(self.releases.get() + 1);
        if self.releases.get() == 1 {
            return Err(classified_error(ErrorKind::InvalidState, "retry release"));
        }
        Ok(())
    }
}

#[test]
fn removal_withholds_partial_teardown_and_rejects_foreign_world_before_teardown() {
    let mut world = World::new().unwrap();
    world.finish_registration().unwrap();
    let mut foreign = World::new().unwrap();
    foreign.finish_registration().unwrap();
    let mut schedule = Schedule::new();
    let runs = Rc::new(Cell::new(0));
    let releases = Rc::new(Cell::new(0));
    let id = StageId(42);
    schedule
        .install_stage(
            id,
            None,
            StageProbe {
                runs: runs.clone(),
                releases: releases.clone(),
            },
        )
        .unwrap();
    schedule.run(&mut world).unwrap();
    assert!(schedule.remove_stage(id, &mut foreign).is_err());
    assert_eq!(releases.get(), 0);
    schedule.run(&mut world).unwrap();
    assert_eq!(runs.get(), 2);
    assert!(schedule.remove_stage(id, &mut world).is_err());
    assert!(schedule.stage::<StageProbe>(id).is_some());
    assert!(schedule.run_stages(&mut world, &[id]).is_err());
    schedule.run(&mut world).unwrap();
    assert_eq!(runs.get(), 2);
    assert!(schedule.remove_stage(id, &mut world).is_ok());
    assert!(schedule.stage::<StageProbe>(id).is_none());
    assert_eq!(releases.get(), 2);
    world.close().unwrap();
    foreign.close().unwrap();
}
