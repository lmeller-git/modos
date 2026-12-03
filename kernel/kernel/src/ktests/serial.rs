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
        unsafe { core::arch::asm!("int 0xff") };
        f.write_str("after the interrupt")
    }
}

/// The panic handler must still print and report the panic.
// F-26: it spins on the serial lock the panicking print holds.
#[kernel_test(should_panic, ignore, timeout_ms = 5000)]
fn panic_while_printing() {
    early_println!("{PanicOnFormat}");
}

// F-8: the spurious handler spins on the serial lock the interrupted print holds.
#[kernel_test(ignore, timeout_ms = 5000)]
fn interrupt_while_printing() {
    early_println!("{InterruptOnFormat}");
}
