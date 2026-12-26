use conquer_once::spin::OnceCell;
use x86_64::structures::idt::InterruptDescriptorTable;

use crate::{
    gdt,
    irq::{
        handlers::{
            breakpoint_handler,
            double_fault_handler,
            error_interrupt_handler,
            gpf_handler,
            nmi_handler,
            page_fault_handler,
            spurious_interrupt_handler,
            timer_interrupt,
        },
        irq_dispatch,
    },
};

macro_rules! populate_external_vectors {
    ($idt:expr, $($hi:expr),*) => {
        $(
            $idt[($hi << 4) | 0x0].set_handler_fn(irq_dispatch::<{ ($hi << 4) | 0x0 }>);
            $idt[($hi << 4) | 0x1].set_handler_fn(irq_dispatch::<{ ($hi << 4) | 0x1 }>);
            $idt[($hi << 4) | 0x2].set_handler_fn(irq_dispatch::<{ ($hi << 4) | 0x2 }>);
            $idt[($hi << 4) | 0x3].set_handler_fn(irq_dispatch::<{ ($hi << 4) | 0x3 }>);
            $idt[($hi << 4) | 0x4].set_handler_fn(irq_dispatch::<{ ($hi << 4) | 0x4 }>);
            $idt[($hi << 4) | 0x5].set_handler_fn(irq_dispatch::<{ ($hi << 4) | 0x5 }>);
            $idt[($hi << 4) | 0x6].set_handler_fn(irq_dispatch::<{ ($hi << 4) | 0x6 }>);
            $idt[($hi << 4) | 0x7].set_handler_fn(irq_dispatch::<{ ($hi << 4) | 0x7 }>);
            $idt[($hi << 4) | 0x8].set_handler_fn(irq_dispatch::<{ ($hi << 4) | 0x8 }>);
            $idt[($hi << 4) | 0x9].set_handler_fn(irq_dispatch::<{ ($hi << 4) | 0x9 }>);
            $idt[($hi << 4) | 0xA].set_handler_fn(irq_dispatch::<{ ($hi << 4) | 0xA }>);
            $idt[($hi << 4) | 0xB].set_handler_fn(irq_dispatch::<{ ($hi << 4) | 0xB }>);
            $idt[($hi << 4) | 0xC].set_handler_fn(irq_dispatch::<{ ($hi << 4) | 0xC }>);
            $idt[($hi << 4) | 0xD].set_handler_fn(irq_dispatch::<{ ($hi << 4) | 0xD }>);
            $idt[($hi << 4) | 0xE].set_handler_fn(irq_dispatch::<{ ($hi << 4) | 0xE }>);
            $idt[($hi << 4) | 0xF].set_handler_fn(irq_dispatch::<{ ($hi << 4) | 0xF }>);
        )*
    };
}

pub(crate) static IDT: OnceCell<InterruptDescriptorTable> = OnceCell::uninit();

pub(crate) fn init_idt() {
    let mut idt = InterruptDescriptorTable::new();

    idt.breakpoint.set_handler_fn(breakpoint_handler);
    // SAFETY: `build_tss` maps a separate stack for each of these IST indices on every core.
    unsafe {
        idt.double_fault
            .set_handler_fn(double_fault_handler)
            .set_stack_index(gdt::DOUBLE_FAULT_IST_INDEX);
        idt.non_maskable_interrupt
            .set_handler_fn(nmi_handler)
            .set_stack_index(gdt::NMI_IST_INDEX);
    }
    idt.page_fault.set_handler_fn(page_fault_handler);
    idt.general_protection_fault.set_handler_fn(gpf_handler);

    populate_external_vectors!(
        idt, 0x2, 0x3, 0x4, 0x5, 0x6, 0x7, 0x8, 0x9, 0xA, 0xB, 0xC, 0xD, 0xE, 0xF
    );

    idt[InterruptIndex::Timer as u8].set_handler_fn(timer_interrupt);
    idt[InterruptIndex::Error as u8].set_handler_fn(error_interrupt_handler);
    idt[InterruptIndex::Spurious as u8].set_handler_fn(spurious_interrupt_handler);

    IDT.init_once(|| idt);
    IDT.get().expect("initialised above").load();
}

#[repr(u8)]
pub(crate) enum InterruptIndex {
    Timer = 0x20,
    // Keyboard = 0x21,
    Error = 0x21,
    Spurious = 0xFF,
}

#[cfg(kernel_test)]
mod ktests {
    use core::hint::black_box;

    use ktest::kernel_test;

    use crate::apic::lapic::with_lapic;

    /// Recurses until the stack runs into its guard page.
    #[inline(never)]
    #[expect(unconditional_recursion, reason = "ends in a fault")]
    fn recurse(depth: u64) -> u64 {
        let frame = black_box([depth; 64]);
        recurse(depth + 1) + frame[0]
    }

    /// The page fault on the guard page cannot push its frame, so it escalates to a double fault,
    /// which only survives on its IST stack (otherwise the machine resets).
    #[kernel_test(should_panic)]
    fn stack_overflow() {
        black_box(recurse(0));
    }

    #[kernel_test(should_panic)]
    fn general_protection() {
        let non_canonical = 0x8000_0000_0000_0000 as *const u64;
        // SAFETY: not sound: faults on purpose, and the handler does not return.
        unsafe { non_canonical.read_volatile() };
    }

    #[kernel_test(should_panic)]
    fn breakpoint() {
        // SAFETY: raises #BP, whose handler does not return.
        unsafe { core::arch::asm!("int3") };
    }

    /// NMIs run on their own IST stack.
    #[kernel_test(should_panic)]
    #[expect(clippy::infinite_loop, reason = "the NMI handler panics")]
    fn nmi() {
        // SAFETY: the lapic is this core's own and enabled, and the IDT handles the NMI.
        with_lapic(|lapic| unsafe {
            let id = lapic.id();
            lapic.send_nmi(id);
        });
        loop {
            core::hint::spin_loop();
        }
    }
}
