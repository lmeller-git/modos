#![no_std]

extern crate alloc;
#[cfg(test)]
extern crate std;

mod interrupt;
mod ioapic;
mod pic;
mod serial;

use core::{convert::Infallible, fmt};

use arch_x86_64_primitives::Primitive;
pub use ioapic::{IoApicError, IoApicLine};
pub use kernel_acpi::{InterruptConfig, InterruptConfigError, MapMmioFn, NanosFn};
use platform_interfaces::{
    debug::DebugOutCapability,
    power::{ExitCode, ShutdownCapability},
    serial::SerialWriterCapability,
};
use serial::Console;
use spin::Lazy;
use uart_16550::SerialPort;

pub struct PcX86_64;

/// The PC backend has no way to restart the machine yet.
#[derive(Clone, Copy, Debug, thiserror::Error, PartialEq, Eq)]
#[error("restarting is not supported")]
pub struct RestartUnsupported;

impl ShutdownCapability for PcX86_64 {
    type Error = RestartUnsupported;

    fn shutdown(code: ExitCode) -> ! {
        #[cfg(feature = "qemu-platform")]
        exit_qemu(code);
        #[cfg(not(feature = "qemu-platform"))]
        let _ = code;
        halt()
    }

    fn restart() -> Result<Infallible, RestartUnsupported> {
        Err(RestartUnsupported)
    }
}

/// Ends the VM, if it has an `isa-debug-exit` device.
#[cfg(feature = "qemu-platform")]
fn exit_qemu(code: ExitCode) {
    let value: u32 = match code {
        ExitCode::Success => 0x10,
        ExitCode::Failure => 0x11,
    };
    // SAFETY: port 0xf4 is QEMU's `isa-debug-exit` with this feature, and a write only ends the
    // VM.
    unsafe { x86_64::instructions::port::Port::new(0xf4).write(value) };
}

fn halt() -> ! {
    x86_64::instructions::interrupts::disable();
    loop {
        // An NMI still wakes the cpu.
        x86_64::instructions::hlt();
    }
}

/// QEMU's `isa-debugcon` port.
#[cfg(feature = "qemu-platform")]
const DEBUGCON_PORT: u16 = 0xe9;

impl DebugOutCapability for PcX86_64 {
    #[cfg(feature = "qemu-platform")]
    fn write_debug(bytes: &[u8]) {
        let mut port = x86_64::instructions::port::PortWriteOnly::<u8>::new(DEBUGCON_PORT);
        for &byte in bytes {
            // SAFETY: port 0xe9 is unassigned on a PC unless a debugcon claims it, so the
            // write has no effect beyond that device.
            unsafe { port.write(byte) };
        }
    }

    #[cfg(not(feature = "qemu-platform"))]
    fn write_debug(_: &[u8]) {}
}

impl SerialWriterCapability for PcX86_64 {
    type Error = fmt::Error;

    fn write_str(msg: &str) -> fmt::Result {
        Self::write_fmt(format_args!("{msg}"))
    }

    fn write_fmt(args: fmt::Arguments<'_>) -> fmt::Result {
        SERIAL.print(args)
    }

    fn try_flush() -> bool {
        SERIAL.try_flush()
    }
}

static SERIAL: Lazy<Console<SerialPort, Primitive>> = Lazy::new(|| {
    // SAFETY: 0x3F8 is COM1 on a PC, and only `SERIAL` drives it.
    let mut port = unsafe { SerialPort::new(0x3F8) };
    port.init();
    Console::new(port)
});
