//! Printing survives re-entry on the same core.

use core::fmt;

use early_log::early_println;
use ktest::kernel_test;

/// Panics while being formatted, so inside the serial lock.
struct PanicOnFormat;

impl fmt::Display for PanicOnFormat {
    fn fmt(&self, _: &mut fmt::Formatter<'_>) -> fmt::Result {
        panic!("formatting failed");
    }
}

/// Raises the spurious vector, whose handler prints, while being formatted.
struct InterruptOnFormat;

impl fmt::Display for InterruptOnFormat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // SAFETY: vector 0xff has an IDT handler, which returns with all registers restored.
        unsafe { core::arch::asm!("int 0xff") };
        f.write_str("after the interrupt")
    }
}

// Currently early_println deadlocks.
// TOOD: fix
#[kernel_test(should_panic, ignore, timeout_ms = 5000)]
fn panic_while_printing() {
    early_println!("{PanicOnFormat}");
}

// Currently early_println deadlocks.
// TODO: fix
#[kernel_test(ignore, timeout_ms = 5000)]
fn interrupt_while_printing() {
    early_println!("{InterruptOnFormat}");
}
