//! Boot glue for the in-kernel test runner (`cfg(kernel_test)`).

use core::hint::spin_loop;

use arch::interface::cpu::CpuDataCapability;
use boot::LateBootInfo;
use kernel_tests::Plan;
use platform::{
    TargetPlatform,
    interface::power::{ExitCode, ShutdownCapability},
};
use spin::Once;

/// Global test execution plan for this boot.
static PLAN: Once<Plan> = Once::new();

/// Reads the plan before boot info is handed off.
pub(crate) fn init(boot_info: &LateBootInfo) {
    match Plan::from_cmdline(boot_info.cmdline) {
        Ok(plan) => {
            PLAN.call_once(|| plan);
        }
        Err(err) => {
            kernel_tests::abort(err);
            TargetPlatform::shutdown(ExitCode::Failure)
        }
    }
}

/// The BSP runs the tests, the other cores stay idle.
pub(crate) fn core_main() -> ! {
    if !arch::TargetArch::my_cpu().is_bsp {
        loop {
            spin_loop();
        }
    }
    let plan = PLAN
        .get()
        .expect("test plan is prepared before core release");
    let code = if plan.run() {
        ExitCode::Success
    } else {
        ExitCode::Failure
    };
    TargetPlatform::shutdown(code)
}

/// Checks the runner itself: results, panics and faults must reach the harness.
mod tests {
    use alloc::vec::Vec;

    use test_types::kernel_test;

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
