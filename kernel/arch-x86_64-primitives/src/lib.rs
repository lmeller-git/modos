#![no_std]

use core::{
    num::NonZeroUsize,
    ptr::NonNull,
    sync::atomic::{AtomicPtr, Ordering},
};

use arch_interfaces::{cpu::CpuDataCapability, interrupt::InterruptHandlerCapability};
use boot::mp::BootCpu;
use kernel_types::cpu::CpuId;
use x86_64::{
    instructions::interrupts,
    registers::model_specific::GsBase,
    structures::{
        gdt::{GlobalDescriptorTable, SegmentSelector},
        tss::TaskStateSegment,
    },
};

pub struct Primitive;

pub struct Selectors {
    pub code_selector: SegmentSelector,
    pub data_selector: SegmentSelector,
    pub tss_selector: SegmentSelector,
}

#[repr(C)]
pub struct CPUData {
    pub self_ptr: *const CPUData,
    pub cpu: BootCpu,
    pub stack: NonNull<u8>,
    pub gdt: GlobalDescriptorTable,
    pub selectors: Selectors,
    pub tss: &'static TaskStateSegment,
    pub cls: *const [u8],
    /// cls bases of all cores indexed by `logical_id`.
    pub cls_table: &'static [AtomicPtr<u8>],
}

impl CPUData {
    /// Total count of cores.
    pub fn cpu_count(&self) -> NonZeroUsize {
        NonZeroUsize::new(self.cls_table.len()).expect("the cls table holds at least the BSP")
    }

    /// Makes this cores cls visible to other cores.
    pub fn publish_cls(&self) {
        self.cls_table[self.cpu.logical_id.value()]
            .store(self.cls.cast::<u8>().cast_mut(), Ordering::Release);
    }
}

pub fn my_cpu() -> &'static CPUData {
    // SAFETY: arch init points `GsBase` at this core's leaked, never moved `CPUData` before
    // anything calls this.
    unsafe { &*GsBase::read().as_ptr() }
}

impl CpuDataCapability for Primitive {
    fn cpu_count() -> NonZeroUsize {
        my_cpu().cpu_count()
    }

    fn my_cpu() -> BootCpu {
        my_cpu().cpu
    }

    fn public_data_base() -> *const () {
        my_cpu().cls.cast()
    }

    fn public_data_base_of(cpu: CpuId) -> Option<*const ()> {
        let base = my_cpu().cls_table.get(cpu.value())?.load(Ordering::Acquire);
        (!base.is_null()).then_some(base.cast_const().cast())
    }
}

impl InterruptHandlerCapability for Primitive {
    fn enable() {
        interrupts::enable();
    }

    fn disable() {
        interrupts::disable();
    }

    fn is_enabled() -> bool {
        interrupts::are_enabled()
    }

    fn without_interrupts<R>(f: impl FnOnce() -> R) -> R {
        interrupts::without_interrupts(f)
    }
}
