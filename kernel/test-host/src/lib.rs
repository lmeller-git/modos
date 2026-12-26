//! Shared helpers for host unit tests.

#![no_std]
#![cfg(not(target_os = "none"))]

extern crate std;

use core::cell::Cell;

use arch_interfaces::interrupt::InterruptHandlerCapability;
use proptest::{prelude::*, test_runner::Config};

#[cfg(any(miri, loom, shuttle))]
const CASES: u32 = 8;
#[cfg(not(any(miri, loom, shuttle)))]
const CASES: u32 = 512;

/// Property-test config: fewer cases under miri, loom and shuttle, no failure-persistence files.
pub fn config() -> Config {
    Config {
        cases: CASES,
        failure_persistence: None,
        ..Config::default()
    }
}

/// Whether `f` panics.
pub fn panics<R>(f: impl FnOnce() -> R) -> bool {
    std::panic::catch_unwind(core::panic::AssertUnwindSafe(f)).is_err()
}

/// Addresses biased towards the edges of an `align`-sized block.
pub fn edge_addr(align: usize) -> impl Strategy<Value = usize> {
    (any::<usize>(), 0..4u8, any::<usize>()).prop_map(move |(raw, mode, any_off)| {
        let off = match mode {
            0 => 0,
            1 => 1.min(align - 1),
            2 => align - 1,
            _ => any_off % align,
        };
        (raw & !(align - 1)) | off
    })
}

std::thread_local!(static IRQ_ENABLED: Cell<bool> = const { Cell::new(true) });

/// Simulated interrupt flag, initially enabled; every thread is a CPU.
pub struct FakeIrq;

impl InterruptHandlerCapability for FakeIrq {
    fn enable() {
        IRQ_ENABLED.set(true);
    }

    fn disable() {
        IRQ_ENABLED.set(false);
    }

    fn is_enabled() -> bool {
        IRQ_ENABLED.get()
    }

    fn without_interrupts<R>(f: impl FnOnce() -> R) -> R {
        let was_enabled = IRQ_ENABLED.replace(false);
        let ret = f();
        IRQ_ENABLED.set(was_enabled);
        ret
    }
}
