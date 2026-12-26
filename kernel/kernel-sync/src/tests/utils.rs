use alloc::{sync::Arc, vec::Vec};
use core::cell::Cell;
use std::thread;

use arch_interfaces::interrupt::InterruptHandlerCapability;
use lock_api::{Mutex, RawMutex};

use crate::{IrqSafeRawMutex, RawSpinMutex};

#[cfg(any(miri, loom, shuttle))]
const ITEMS: usize = 50;
#[cfg(not(any(miri, loom, shuttle)))]
const ITEMS: usize = 5_000;
const THREADS: usize = 4;

/// Loses updates unless `R` excludes.
pub(super) fn exclusion<R: RawMutex + Send + Sync + 'static>() {
    let lock = Arc::new(Mutex::<R, _>::new(0));
    let threads: Vec<_> = (0..THREADS)
        .map(|_| {
            let lock = lock.clone();
            thread::spawn(move || {
                for _ in 0..ITEMS {
                    let mut guard = lock.lock();
                    let value = *guard;
                    thread::yield_now();
                    *guard = value + 1;
                }
            })
        })
        .collect();
    for t in threads {
        t.join().unwrap();
    }
    assert_eq!(*lock.lock(), THREADS * ITEMS);
}

std::thread_local!(static ENABLED: Cell<bool> = const { Cell::new(true) });

/// Simulated interrupt flag; every thread is a CPU.
pub(super) struct FakeIrq;

impl InterruptHandlerCapability for FakeIrq {
    fn enable() {
        ENABLED.set(true);
    }

    fn disable() {
        ENABLED.set(false);
    }

    fn is_enabled() -> bool {
        ENABLED.get()
    }

    fn without_interrupts<R>(_: impl FnOnce() -> R) -> R {
        unimplemented!()
    }
}

/// Spinlock that must only be operated with interrupts off.
pub(super) struct IrqOffLock(RawSpinMutex);

// SAFETY: forwards to `RawSpinMutex`.
unsafe impl RawMutex for IrqOffLock {
    type Guard = <RawSpinMutex as RawMutex>::Guard;

    const INIT: Self = Self(<RawSpinMutex>::INIT);

    fn lock(&self) -> Self::Guard {
        assert!(!FakeIrq::is_enabled());
        self.0.lock()
    }

    fn try_lock(&self) -> Option<Self::Guard> {
        assert!(!FakeIrq::is_enabled());
        self.0.try_lock()
    }

    unsafe fn unlock(&self, guard: Self::Guard) {
        // SAFETY: forwarded from the caller.
        unsafe { self.0.unlock(guard) };
        assert!(!FakeIrq::is_enabled(), "enabled before the release");
    }

    fn is_locked(&self) -> bool {
        self.0.is_locked()
    }
}

// SAFETY: as for `RawSpinMutex`.
unsafe impl IrqSafeRawMutex for IrqOffLock {}
