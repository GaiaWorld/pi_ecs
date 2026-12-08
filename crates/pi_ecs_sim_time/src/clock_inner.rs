use super::{SimClock, SimDuration, SimInstant};

impl SimInstant {
    pub(super) const fn from_ticks_inner(ticks: u64) -> Self {
        Self(ticks)
    }

    pub(super) const fn checked_add_inner(self, duration: SimDuration) -> Option<Self> {
        match self.0.checked_add(duration.0) {
            Some(ticks) => Some(Self(ticks)),
            None => None,
        }
    }
}

impl SimDuration {
    pub(super) const fn from_ticks_inner(ticks: u64) -> Self {
        Self(ticks)
    }

    pub(super) const fn checked_add_inner(self, other: Self) -> Option<Self> {
        match self.0.checked_add(other.0) {
            Some(ticks) => Some(Self(ticks)),
            None => None,
        }
    }
}

impl SimClock {
    pub(super) const fn new_inner(now: SimInstant) -> Self {
        Self { now }
    }

    pub(super) fn advance_by_inner(&mut self, duration: SimDuration) -> Option<SimInstant> {
        let next = self.now.checked_add(duration)?;
        self.now = next;
        Some(next)
    }
}
