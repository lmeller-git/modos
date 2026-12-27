#![no_std]
#![no_main]

extern crate alloc;

use alloc::string::String;
use core::{panic::PanicInfo, str::FromStr};

use arch::interface::{
    cpu::SmpCapability,
    init::InitCapability,
    interrupt::InterruptHandlerCapability,
};
use early_log::early_println;
use kernel_types::cpu::CpuId;
use platform::{
    TargetPlatform,
    interface::{
        power::{ExitCode, ShutdownCapability},
        serial::SerialWriterCapability,
    },
};

#[cfg(target_arch = "x86_64")]
mod i8042;
#[cfg(kernel_test)]
#[allow(
    clippy::expect_used,
    clippy::panic,
    clippy::unwrap_used,
    reason = "test code"
)]
mod ktests;
#[cfg(kernel_test)]
#[allow(
    clippy::expect_used,
    clippy::panic,
    clippy::unwrap_used,
    reason = "test code"
)]
mod test_run;
#[cfg(kernel_test)]
use test_run::core_main;

#[unsafe(no_mangle)]
unsafe extern "C" fn _start() -> ! {
    early_log::set_sink(platform::_serial_print);

    let boot_info = boot::build_bootinfo().expect("invalid boot info");
    early_println!("Hello there!");

    let init_once = arch::TargetArch::initialize().expect("arch initialised twice");

    arch::TargetArch::early_init(&init_once, &boot_info).expect("early init failed");

    early_heap::init(&GLOBAL_ALLOCATOR);

    let string = String::from_str("Hello world");
    early_println!("We allocated this on the heap: {:?}", string);

    let late_info = boot_info.into_late().expect("invalid late boot info");

    arch::TargetArch::late_init(&init_once, &late_info).expect("late init failed");
    early_println!("Completed late init");

    irq::init();
    #[cfg(target_arch = "x86_64")]
    i8042::init();

    #[cfg(kernel_test)]
    test_run::init(&late_info);

    arch::TargetArch::core_release(init_once, late_info, core_main)
}

#[core_local::core_local]
static CORE_ID: CpuId = CpuId::new(0);

#[cfg(not(kernel_test))]
fn core_main() -> ! {
    use core::hint::spin_loop;

    use arch::interface::cpu::CpuDataCapability;

    let cpu = arch::TargetArch::my_cpu();
    early_println!("Hello from cpu {:?}", cpu);

    CORE_ID.with_mut(|id| *id = cpu.logical_id);

    for _ in 0..10000 {
        spin_loop();
    }

    CORE_ID.with(|id| assert_eq!(*id, cpu.logical_id));

    for _ in 0..1000000 {
        spin_loop();
    }

    TargetPlatform::shutdown(ExitCode::Success)
}

#[panic_handler]
fn kernel_panic(info: &PanicInfo<'_>) -> ! {
    <arch::TargetArch as InterruptHandlerCapability>::disable();
    early_println!("Panic: {:?}", info);
    #[cfg(kernel_test)]
    kernel_tests::on_panic();
    try_flush_serial();
    exit(ExitCode::Failure)
}

/// Gives another CPU some time to finish printing. Gives up if it does not.
fn try_flush_serial() {
    const ATTEMPTS: usize = 1_000_000;
    for _ in 0..ATTEMPTS {
        if TargetPlatform::try_flush() {
            break;
        }
        core::hint::spin_loop();
    }
}

fn exit(code: ExitCode) -> ! {
    #[cfg(kernel_test)]
    {
        use platform::interface::debug::DebugOutCapability;
        kernel_tests::dump_coverage(TargetPlatform::write_debug);
    }
    TargetPlatform::shutdown(code)
}

#[global_allocator]
pub static GLOBAL_ALLOCATOR: early_heap::linked_list::SafeHeap =
    early_heap::linked_list::get_alloc();
