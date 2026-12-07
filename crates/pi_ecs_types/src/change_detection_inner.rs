//! 回绕变化时间和观察窗口的计算。
use super::{ChangeTick, ChangeWindow};
use std::num::NonZeroU32;

impl ChangeTick {
    pub(super) fn before_inner(self, age: u32) -> Self {
        let ordinal = self.get() - 1;
        let age = age % u32::MAX;
        let previous = if ordinal >= age {
            ordinal - age
        } else {
            u32::MAX - (age - ordinal)
        };
        Self(NonZeroU32::new(previous + 1).unwrap())
    }

    pub(super) fn wrapping_age_inner(self, previous: Self) -> u32 {
        self.get().wrapping_sub(previous.get()) - u32::from(self.get() < previous.get())
    }

    pub(super) fn rebase_expired_inner(self, mark: &mut Self) {
        if self.wrapping_age_inner(*mark) >= Self::MAX_AGE {
            *mark = self.before_inner(Self::MAX_AGE);
        }
    }
    pub(super) fn new_inner(value: NonZeroU32) -> Self {
        Self(value)
    }
    pub(super) fn get_inner(self) -> u32 {
        self.0.get()
    }
    pub(super) fn next_inner(self) -> Self {
        Self(NonZeroU32::new(self.get().wrapping_add(1)).unwrap_or(NonZeroU32::MIN))
    }
    pub(super) fn age_inner(self, previous: Self) -> Option<u32> {
        let distance = self.wrapping_age(previous);
        (distance < (1 << 31)).then_some(distance)
    }
}

impl ChangeWindow {
    pub(super) fn contains_inner(self, value: Option<ChangeTick>) -> bool {
        let Some(age) = value.and_then(|value| self.this_run.age_of(value)) else {
            return false;
        };
        let bound = match self.last_run {
            Some(last) => match self.this_run.age_of(last) {
                Some(age) => age.min(ChangeTick::MAX_AGE),
                None => return false,
            },
            None => ChangeTick::MAX_AGE,
        };
        age < bound
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wraps_past_zero_without_changing_the_window_endpoints() {
        let before = ChangeTick::new(NonZeroU32::new(u32::MAX - 1).unwrap());
        let last = before.next();
        let now = last.next();
        assert_eq!(now.get(), 1);
        assert_eq!(now.age_of(last), Some(1));
        let window = ChangeWindow {
            last_run: Some(before),
            this_run: now,
        };
        assert!(window.contains(Some(last)));
        assert!(window.contains(Some(now)));
        assert!(!window.contains(Some(before)));
        assert!(!window.contains(Some(now.next())));
        assert!(!window.contains(None));
        let first_run = ChangeWindow {
            last_run: None,
            this_run: now,
        };
        assert!(first_run.contains(Some(ChangeTick::INITIAL)));
        assert!(!first_run.contains(Some(now.before(ChangeTick::MAX_AGE))));
        assert_eq!(std::mem::size_of::<ChangeTick>(), 4);
        assert_eq!(std::mem::size_of::<Option<ChangeTick>>(), 4);
        assert!(first_run.contains(Some(now)));
        assert_eq!(now.before(1), last);
    }
}
