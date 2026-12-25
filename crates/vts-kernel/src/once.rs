//! Statics that are handed out once.

use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicBool, Ordering};

use crate::cpu;

/// A static value for its only user. [`take`](TakeOnce::take) hands it out once, so there are
/// never two references to it.
pub(crate) struct TakeOnce<T> {
    taken: AtomicBool,
    value: UnsafeCell<T>,
}

// SAFETY: `take` hands out the only reference, to one caller. What it gets may be used wherever
// a `T` may be sent.
unsafe impl<T: Send> Sync for TakeOnce<T> {}

impl<T> TakeOnce<T> {
    pub(crate) const fn new(value: T) -> Self {
        TakeOnce {
            taken: AtomicBool::new(false),
            value: UnsafeCell::new(value),
        }
    }

    /// The value; `None` after the first call.
    #[expect(clippy::mut_from_ref, reason = "only the first call gets it")]
    pub(crate) fn take(&'static self) -> Option<&'static mut T> {
        // Not `swap`: the first call comes before the MMU is on, and exclusive accesses need
        // normal memory. With interrupts masked nothing comes in between.
        let was_masked = cpu::irq_masked();
        cpu::disable_irq();
        let first = !self.taken.load(Ordering::Relaxed);
        self.taken.store(true, Ordering::Relaxed);
        if !was_masked {
            cpu::enable_irq();
        }
        // SAFETY: `first` is true for one call only, so this is the only reference.
        first.then(|| unsafe { &mut *self.value.get() })
    }
}
