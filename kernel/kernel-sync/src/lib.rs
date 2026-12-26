//! Kernel synchronisation primitives.
//!
//! - [`IrqMutex`]: keeps local interrupts off while held, around any [`IrqSafeRawMutex`].
//! - [`RawSpinMutex`]: raw spinlock, `spin::Mutex` underneath.

#![no_std]

#[cfg(test)]
extern crate alloc;
#[cfg(test)]
extern crate std;

mod irq;
mod spin;
#[cfg(test)]
mod tests;

pub use irq::{IrqGuard, IrqMutex, IrqMutexGuard, IrqSafeRawMutex, RawIrqMutex};
pub use lock_api;

pub use self::spin::{RawSpinMutex, SpinMutex, SpinMutexGuard};
