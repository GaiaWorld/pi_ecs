use pi_ecs_sim_time::{SimClock, SimDuration, SimInstant, Timer, TimerKey};

#[test]
fn deadlines_use_the_accumulated_clock_even_when_the_timer_has_not_been_polled() {
    let start = SimInstant::from_ticks(20);
    let mut clock = SimClock::new(start);
    let mut timer = Timer::<&str, 8, 4, 1>::new(start.ticks());
    let two_ticks = SimDuration::from_ticks(2);
    clock
        .advance_by(two_ticks.checked_add(SimDuration::from_ticks(3)).unwrap())
        .unwrap();

    let deadline = clock.now().checked_add(two_ticks).unwrap();
    let canceled: TimerKey = timer.schedule_at(deadline.ticks(), "canceled");
    timer.schedule_at(deadline.ticks(), "wake");
    assert_eq!(timer.cancel(canceled), Some("canceled"));
    assert_eq!(timer.pop(clock.now().ticks()), None);
    clock.advance_by(two_ticks).unwrap();
    assert_eq!(timer.pop(clock.now().ticks()), Some("wake"));
    assert_eq!(timer.pop(clock.now().ticks()), None);
}

#[test]
fn overflow_does_not_change_the_clock() {
    let last = SimInstant::from_ticks(u64::MAX - 1);
    let mut clock = SimClock::new(last);
    assert_eq!(clock.advance_by(SimDuration::from_ticks(2)), None);
    assert_eq!(clock.now(), last);
}
