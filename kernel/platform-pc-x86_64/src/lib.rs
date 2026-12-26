#![no_std]

extern crate alloc;
#[cfg(test)]
extern crate std;

mod interrupt;
mod ioapic;
mod pic;
mod serial;

use arch_x86_64_primitives::Primitive;
pub use ioapic::IoApicLine;
pub use kernel_acpi::{InterruptConfig, InterruptConfigError, MapMmioFn, NanosFn};
use platform_interfaces::{
    debug::DebugOutCapability,
    power::{ExitCode, ShutdownCapability},
    serial::{SerialWriteError, SerialWriterCapability},
};
use serial::Console;
use spin::Lazy;
use uart_16550::SerialPort;

pub struct PcX86_64;

#[cfg(feature = "qemu-platform")]
impl ShutdownCapability for PcX86_64 {
    fn shutdown(code: ExitCode) -> ! {
        // SAFETY: port 0xf4 is QEMU's `isa-debug-exit` with this feature, and a write only ends the
        // VM.
        unsafe {
            use x86_64::instructions::port::Port;
            let mut port = Port::<u32>::new(0xf4);
            let value = match code {
                ExitCode::Success => 0x10,
                ExitCode::Failure => 0x11,
            };
            port.write(value);
        }
        unreachable!()
    }

    fn restart() -> ! {
        panic!("not supported")
    }
}

#[cfg(not(feature = "qemu-platform"))]
impl ShutdownCapability for PcX86_64 {
    fn shutdown(_: ExitCode) -> ! {
        todo!()
    }

    fn restart() -> ! {
        todo!()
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
    fn write_str(msg: &str) -> Result<(), SerialWriteError> {
        Self::write_fmt(format_args!("{msg}"))
    }

    fn write_fmt(args: core::fmt::Arguments<'_>) -> Result<(), SerialWriteError> {
        SERIAL
            .print(args)
            .map_err(|_| SerialWriteError::Unknown { msg: "unknown" })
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
