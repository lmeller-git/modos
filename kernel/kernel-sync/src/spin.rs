use lock_api::{GuardSend, RawMutex};
use spin::{
    mutex::{Mutex, MutexGuard},
    relax::{Loop, RelaxStrategy, Spin},
};

use crate::irq::IrqSafeRawMutex;

pub type SpinMutex<T> = spin::Mutex<T>;
pub type SpinMutexGuard<'a, T> = MutexGuard<'a, T>;

/// [`spin::mutex::Mutex`] as a raw lock
pub struct RawSpinMutex<R = Spin>(Mutex<(), R>);

// SAFETY: `spin::Mutex` excludes, and leaking its guard keeps it locked until `unlock`.
unsafe impl<R: RelaxStrategy> RawMutex for RawSpinMutex<R> {
    type Guard = GuardSend;

    const INIT: Self = Self(Mutex::new(()));

    fn lock(&self) -> GuardSend {
        MutexGuard::leak(self.0.lock());
        GuardSend::new()
    }

    fn try_lock(&self) -> Option<GuardSend> {
        self.0.try_lock().map(|guard| {
            MutexGuard::leak(guard);
            GuardSend::new()
        })
    }

    unsafe fn unlock(&self, _: GuardSend) {
        // SAFETY: the caller holds the lock, whose guard was leaked.
        unsafe { self.0.force_unlock() };
    }

    fn is_locked(&self) -> bool {
        self.0.is_locked()
    }
}

// Not for every `R`: a `RelaxStrategy` may sleep or enable interrupts.
// SAFETY: only spins on atomics; never sleeps, needs an interrupt or changes interrupt state.
unsafe impl IrqSafeRawMutex for RawSpinMutex<Spin> {}
// SAFETY: as above.
unsafe impl IrqSafeRawMutex for RawSpinMutex<Loop> {}
