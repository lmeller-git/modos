//! Platform interrupt-controller capability for the PC.
//!
//! Firmware discovery and controller bring-up are inherent PC operations, not part of the generic
//! platform interface.

use irq_interfaces::x86::{IsaIrq, IsaIrqCapability};
use kernel_acpi::{InterruptConfig, InterruptConfigError, MapMmioFn, NanosFn};
use kernel_types::{addr::PhysAddr, cpu::CpuId, hhdm::Hhdm};
use platform_interfaces::interrupt::{InterruptControllerCapability, IrqSpec, IrqTarget};

use crate::{PcX86_64, ioapic, pic};

impl PcX86_64 {
    /// Parse the firmware interrupt topology.
    ///
    /// # Safety
    ///
    /// `rsdp` must point at a valid RSDP, and the tables it references must be mapped by `hhdm`.
    pub unsafe fn parse_config(
        hhdm: Hhdm,
        rsdp: PhysAddr,
        nanos_since_boot: NanosFn,
    ) -> Result<InterruptConfig, InterruptConfigError> {
        // SAFETY: the caller upholds the same contract.
        unsafe { kernel_acpi::parse(hhdm, rsdp, nanos_since_boot) }
    }

    /// Bring up the platform interrupt controllers.
    ///
    /// # Safety
    ///
    /// Must run on the BSP with interrupts disabled, after `parse_config` and
    /// after the arch has brought up the local APIC. `map_mmio` must map device
    /// memory. `cpus` maps logical CPU ids to hardware APIC ids.
    pub unsafe fn init_interrupt_controllers(
        config: &InterruptConfig,
        bsp_id: u32,
        cpus: &[(CpuId, u32)],
        map_mmio: MapMmioFn,
    ) {
        pic::disable(config.has_legacy_pic);
        ioapic::init(config, bsp_id, cpus, map_mmio);
    }
}

impl InterruptControllerCapability for PcX86_64 {
    type Error = ioapic::IoApicError;
    type Line = ioapic::IoApicLine;

    fn route(spec: IrqSpec, target: IrqTarget) -> Result<Self::Line, Self::Error> {
        ioapic::IoApicManager::global()?.route(spec, target)
    }

    fn mask(line: Self::Line) {
        line.set_masked(true);
    }

    fn unmask(line: Self::Line) {
        line.set_masked(false);
    }

    fn unroute(line: Self::Line) {
        line.park();
    }
}

impl IsaIrqCapability for PcX86_64 {
    type Error = ioapic::IoApicError;

    fn isa_irq(irq: IsaIrq) -> Result<IrqSpec, Self::Error> {
        Ok(ioapic::IoApicManager::global()?.isa_irq_line(irq))
    }
}
