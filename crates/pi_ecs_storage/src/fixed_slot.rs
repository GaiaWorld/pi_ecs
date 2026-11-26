//! Stable roots for erased storage descriptors.
use std::cell::UnsafeCell;

pub(crate) struct FixedSlot<T>(UnsafeCell<T>);

impl<T> FixedSlot<T> {
    pub(crate) fn new(value: T) -> Self {
        Self(UnsafeCell::new(value))
    }

    pub(crate) fn get(&self) -> *mut T {
        self.0.get()
    }
}

// SAFETY: shared access to this wrapper only returns a raw pointer. Safe read
// projections in Storage are protected by the owner borrow. Structural writes
// require exclusive maintenance; unsafe descriptor users must prove that no
// conflicting access exists. Sharing never grants permission to write T.
unsafe impl<T: Sync> Sync for FixedSlot<T> {}
