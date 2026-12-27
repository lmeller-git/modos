//! Line uniqueness for irq handlers.
//!
//! The platform keeps no claim state, so the core guarantees that a line is registered once. The
//! lock is only held for the insert/remove itself, never across arch, platform or waiting calls.

use alloc::collections::BTreeSet;

use arch::TargetArch;
use kernel_sync::{IrqMutex, RawSpinMutex};

use crate::IrqError;

static CLAIMED: IrqMutex<RawSpinMutex, TargetArch, BTreeSet<u32>> = IrqMutex::new(BTreeSet::new());

/// Exclusive claim on a hardware line. Released on drop.
#[derive(Debug)]
pub(crate) struct Claim(u32);

impl Claim {
    /// Claims `hwirq`.
    pub(crate) fn new(hwirq: u32) -> Result<Self, IrqError> {
        if CLAIMED.lock().insert(hwirq) {
            Ok(Self(hwirq))
        } else {
            Err(IrqError::AlreadyClaimed(hwirq))
        }
    }
}

impl Drop for Claim {
    fn drop(&mut self) {
        CLAIMED.lock().remove(&self.0);
    }
}
