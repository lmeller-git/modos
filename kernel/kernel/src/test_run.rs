//! Boot glue for the in-kernel test runner (`cfg(kernel_test)`).

use core::hint::spin_loop;

use arch::interface::cpu::CpuDataCapability;
use boot::LateBootInfo;
use kernel_tests::Plan;
use ktest::RUN_KEY;
use platform::interface::power::ExitCode;
use spin::Once;

/// Global test execution plan for this boot.
static PLAN: Once<Plan> = Once::new();

/// Reads the plan before boot info is handed off.
pub(crate) fn init(boot_info: &LateBootInfo) {
    let run = boot_info.cmdline.and_then(|cmdline| cmdline.value(RUN_KEY));
    let plan = Plan::parse(run).unwrap_or_else(|err| panic!("{err}"));
    PLAN.call_once(|| plan);
}

/// The BSP runs the tests, the other cores stay idle.
pub(crate) fn core_main() -> ! {
    if !arch::TargetArch::my_cpu().is_bsp {
        loop {
            spin_loop();
        }
    }
    PLAN.get()
        .expect("test plan is prepared before core release")
        .run();
    crate::exit(ExitCode::Success)
}

/// Checks the runner itself: results, panics and faults must reach the harness.
mod tests {
    use alloc::vec::Vec;

    use ktest::kernel_test;

    /// CPUID.1:ECX.POPCNT, which `-cpu` decides.
    fn has_popcnt() -> bool {
        core::arch::x86_64::__cpuid(1).ecx & (1 << 23) != 0
    }

    // Opposite settings, so one of them differs from the default `-cpu`.
    #[kernel_test(qemu_args = ["-cpu", "max,+popcnt"])]
    fn qemu_args_on() {
        assert!(has_popcnt());
    }

    #[kernel_test(qemu_args = ["-cpu", "max,-popcnt"])]
    fn qemu_args_off() {
        assert!(!has_popcnt());
    }

    #[kernel_test]
    fn heap_basic() {
        let values: Vec<u64> = (0..4096).collect();
        assert_eq!(values.iter().sum::<u64>(), 4095 * 4096 / 2);
    }

    #[kernel_test(should_panic)]
    fn panics() {
        panic!("expected");
    }

    static X: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

    #[kernel_test(clean)]
    fn clean1() {
        assert!(!X.swap(true, core::sync::atomic::Ordering::Relaxed));
    }

    #[kernel_test(clean)]
    fn clean2() {
        assert!(!X.swap(true, core::sync::atomic::Ordering::Relaxed));
    }

    #[kernel_test(should_panic)]
    fn page_fault_panics() {
        // SAFETY: the lower half is unmapped, so the read faults (and panics) before producing
        // a value.
        unsafe { core::ptr::read_volatile(core::ptr::dangling::<u64>()) };
    }
}
