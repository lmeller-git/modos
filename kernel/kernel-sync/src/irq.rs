use core::marker::PhantomData;

use arch_interfaces::interrupt::InterruptHandlerCapability;
use lock_api::{GuardNoSend, RawMutex};

/// Mutex that disables local interrupts while held, so handlers on the holding CPU cannot
/// deadlock on it. See [`RawIrqMutex`].
pub type IrqMutex<R, I, T> = lock_api::Mutex<RawIrqMutex<R, I>, T>;
pub type IrqMutexGuard<'a, R, I, T> = lock_api::MutexGuard<'a, RawIrqMutex<R, I>, T>;

/// A raw lock that can be used with local interrupts disabled.
///
/// # Safety
///
/// When called with interrupts disabled, `lock`, `try_lock` and `unlock` must
/// - not sleep or switch to another context,
/// - not need an interrupt on this CPU to make progress,
/// - keep interrupts disabled throughout.
pub unsafe trait IrqSafeRawMutex: RawMutex {}

/// Wraps the raw lock `R` to disable interrupts, through `I`, from before it is acquired until
/// after it is released.
///
/// Interrupts are also off while waiting for `R`. NMIs and faults are not masked: they deadlock
/// if they lock what their CPU holds.
///
/// Guards must be dropped in reverse order of locking: dropping an outer guard first re-enables
/// interrupts while the inner lock is still held.
pub struct RawIrqMutex<R, I> {
    inner: R,
    _irq: PhantomData<fn() -> I>,
}

/// Guard of the inner lock and the interrupt state to restore, which belongs to the locking CPU.
pub struct IrqGuard<G> {
    inner: G,
    irq: SavedIrq,
    _not_send: GuardNoSend,
}

// SAFETY: exclusion is that of `R`, whose guard is held for as long as ours.
unsafe impl<R: IrqSafeRawMutex, I: InterruptHandlerCapability> RawMutex for RawIrqMutex<R, I> {
    type Guard = IrqGuard<R::Guard>;

    const INIT: Self = Self {
        inner: R::INIT,
        _irq: PhantomData,
    };

    fn lock(&self) -> Self::Guard {
        // Note that we are waiting with disabled interrupts here. This could be bad if we could yield or do other work instead.
        // Currently we cannot yield, so it doesnt really matter.
        // An implementation based on retrying try_lock could get around this, but would also loose any fairness guarantees from the raw lock().
        let irq = SavedIrq::disable::<I>();
        IrqGuard::new(self.inner.lock(), irq)
    }

    fn try_lock(&self) -> Option<Self::Guard> {
        let irq = SavedIrq::disable::<I>();
        let Some(inner) = self.inner.try_lock() else {
            irq.restore::<I>();
            return None;
        };
        Some(IrqGuard::new(inner, irq))
    }

    unsafe fn unlock(&self, guard: Self::Guard) {
        // SAFETY: the caller holds the lock, and `guard.inner` came from locking `inner`.
        unsafe { self.inner.unlock(guard.inner) };
        guard.irq.restore::<I>();
    }

    fn is_locked(&self) -> bool {
        self.inner.is_locked()
    }
}

impl<G> IrqGuard<G> {
    fn new(inner: G, irq: SavedIrq) -> Self {
        Self {
            inner,
            irq,
            _not_send: GuardNoSend::new(),
        }
    }
}

/// Interrupt state of this CPU from before [`SavedIrq::disable`].
#[must_use]
struct SavedIrq {
    was_enabled: bool,
}

impl SavedIrq {
    fn disable<I: InterruptHandlerCapability>() -> Self {
        let was_enabled = I::is_enabled();
        if was_enabled {
            I::disable();
        }
        Self { was_enabled }
    }

    fn restore<I: InterruptHandlerCapability>(self) {
        if self.was_enabled {
            I::enable();
        }
    }
}
