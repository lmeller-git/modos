//! I/O APIC management.

use alloc::{boxed::Box, vec, vec::Vec};
use core::num::NonZeroUsize;

use arch_x86_64_primitives::Primitive;
use irq_interfaces::{
    IrqSpec,
    IrqTarget,
    Polarity,
    TriggerMode,
    x86::{IoApicInfo, IsaIrq, IsaOverride},
};
use kernel_acpi::{InterruptConfig, MapMmioFn};
use kernel_sync::{IrqMutex, RawSpinMutex};
use kernel_types::cpu::CpuId;
use spin::Once;
use x2apic::ioapic::{IoApic, IrqFlags, IrqMode, RedirectionTableEntry};
use x86_64::instructions::interrupts;

const IOAPIC_MMIO_LEN: NonZeroUsize = NonZeroUsize::new(0x1000).unwrap();
/// The architectural spurious vector. Firmware may leave pins unmasked, so park them on a
/// harmless vector until a driver claims the GSI.
const PARKING_VECTOR: u8 = 0xFF;

/// Why the I/O APICs cannot serve a request.
#[derive(Clone, Copy, Debug, thiserror::Error, PartialEq, Eq)]
pub enum IoApicError {
    #[error("the I/O APICs are not initialised")]
    NotInitialized,
    #[error("no I/O APIC covers GSI {0}")]
    NoController(u32),
    #[error("firmware reserved GSI {0} for NMI delivery")]
    Reserved(u32),
    #[error("vector {0:#x} does not fit a redirection entry")]
    InvalidVector(u32),
    #[error("{0:?} is unknown or not addressable by an I/O APIC")]
    UnreachableCpu(CpuId),
    #[error("APIC id {0:#x} is not addressable by an I/O APIC")]
    UnreachableApic(u32),
}

static IOAPIC: Once<IoApicManager> = Once::new();

/// Discover and park every I/O APIC, then publish the manager.
pub(crate) fn init(
    config: &InterruptConfig,
    bsp_id: u32,
    cpus: &[(CpuId, u32)],
    map_mmio: MapMmioFn,
) {
    interrupts::without_interrupts(|| {
        // SAFETY: `init_interrupt_controllers`, the only caller, is given firmware's `config` and a
        // `map_mmio` that maps device memory.
        let mgr = unsafe { IoApicManager::new(config, cpus, map_mmio) };
        for nmi in &config.nmi_sources {
            if let Err(err) = mgr.route_nmi(nmi.line, bsp_id) {
                panic!("failed to route NMI source GSI {}: {err}", nmi.line.hwirq);
            }
        }
        IOAPIC.call_once(|| mgr);
    });
}

struct ManagedIoApic {
    ioapic: IoApic,
    info: IoApicInfo,
    max_entry: u8,
}
// SAFETY: IoApic wraps an MMIO pointer; every access goes through the Mutex below.
unsafe impl Send for ManagedIoApic {}

pub(crate) struct IoApicManager {
    /// Taken by the mask path in interrupt context.
    ioapics: IrqMutex<RawSpinMutex, Primitive, Vec<ManagedIoApic>>,
    overrides: Vec<IsaOverride>,
    /// GSIs firmware reserved for NMI delivery. Line uniqueness among drivers is the `irq` core's
    /// job, but only the platform knows these.
    reserved: Vec<u32>,
    /// Destination of each cpu, by logical id; `None` if the I/O APIC cannot address it.
    dests: Box<[Option<XApicDest>]>,
}

/// An xAPIC destination id: 8 bits wide, excluding the `0xFF` broadcast.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct XApicDest(u8);

impl XApicDest {
    fn new(apic_id: u32) -> Option<Self> {
        u8::try_from(apic_id)
            .ok()
            .filter(|&id| id != 0xFF)
            .map(Self)
    }
}

/// The destination of every cpu in `cpus`, indexed by logical id.
fn xapic_dests(cpus: &[(CpuId, u32)]) -> Box<[Option<XApicDest>]> {
    let len = cpus
        .iter()
        .map(|(cpu, _)| cpu.value() + 1)
        .max()
        .unwrap_or(0);
    let mut dests = vec![None; len];
    for &(cpu, apic_id) in cpus {
        dests[cpu.value()] = XApicDest::new(apic_id);
    }
    dests.into()
}

/// A masked entry on the harmless parking vector.
fn parked() -> RedirectionTableEntry {
    let mut entry = RedirectionTableEntry::default();
    entry.set_mode(IrqMode::Fixed);
    entry.set_flags(IrqFlags::MASKED);
    entry.set_vector(PARKING_VECTOR);
    entry
}

/// Finds the I/O APIC covering `gsi` among `(gsi_base, max_entry)` ranges: its index and the pin.
fn resolve_gsi(
    ranges: impl Iterator<Item = (u32, u8)>,
    gsi: u32,
) -> Result<(usize, u8), IoApicError> {
    ranges
        .enumerate()
        .find_map(|(index, (base, max_entry))| {
            let pin = u8::try_from(gsi.checked_sub(base)?).ok()?;
            (pin <= max_entry).then_some((index, pin))
        })
        .ok_or(IoApicError::NoController(gsi))
}

/// The masked redirection entry delivering `line` to `dest`; NMI deliveries have no `vector`.
fn build_entry(
    line: IrqSpec,
    mode: IrqMode,
    vector: Option<u8>,
    dest: u8,
) -> RedirectionTableEntry {
    let mut flags = IrqFlags::MASKED;
    if line.polarity == Polarity::ActiveLow {
        flags |= IrqFlags::LOW_ACTIVE;
    }
    if line.trigger == TriggerMode::Level {
        flags |= IrqFlags::LEVEL_TRIGGERED;
    }

    let mut entry = RedirectionTableEntry::default();
    entry.set_mode(mode);
    entry.set_flags(flags);
    if let Some(vector) = vector {
        entry.set_vector(vector);
    }
    entry.set_dest(dest);
    entry
}

impl IoApicManager {
    pub(crate) fn global() -> Result<&'static Self, IoApicError> {
        IOAPIC.get().ok_or(IoApicError::NotInitialized)
    }

    /// # Safety
    ///
    /// `config` must describe the I/O APICs of this machine, not otherwise in use, and `map_mmio`
    /// must map device memory uncached and for good.
    unsafe fn new(config: &InterruptConfig, cpus: &[(CpuId, u32)], map_mmio: MapMmioFn) -> Self {
        let ioapics = config
            .ioapics
            .iter()
            // SAFETY: the caller guarantees `info.phys` is an I/O APIC that `map_mmio` maps for
            // good, so `virt` stays valid and is ours. Every pin written is at most `max_entry`.
            .map(|info| unsafe {
                let virt = map_mmio(info.phys, IOAPIC_MMIO_LEN);
                let mut ioapic = IoApic::new(virt.as_usize() as u64);
                let max_entry = ioapic.max_table_entry();

                // Firmware may have left pins unmasked: park every entry masked on a harmless vector.
                for pin in 0..=max_entry {
                    ioapic.set_table_entry(pin, parked());
                }

                ManagedIoApic {
                    ioapic,
                    info: *info,
                    max_entry,
                }
            })
            .collect();

        Self {
            ioapics: IrqMutex::new(ioapics),
            overrides: config.overrides.clone(),
            reserved: config.nmi_sources.iter().map(|n| n.line.hwirq).collect(),
            dests: xapic_dests(cpus),
        }
    }

    /// Resolve a legacy ISA IRQ, honouring MADT interrupt source overrides
    /// (default: identity-mapped GSI, edge triggered, active high).
    pub(crate) fn isa_irq_line(&self, isa_irq: IsaIrq) -> IrqSpec {
        self.overrides
            .iter()
            .find(|o| o.isa_irq == isa_irq.get())
            .map_or_else(
                || IrqSpec {
                    hwirq: u32::from(isa_irq.get()),
                    trigger: TriggerMode::Edge,
                    polarity: Polarity::ActiveHigh,
                },
                |o| o.line,
            )
    }

    /// Program `spec`'s redirection entry for `target`, leaving it masked.
    pub(crate) fn route(
        &'static self,
        spec: IrqSpec,
        target: IrqTarget,
    ) -> Result<IoApicLine, IoApicError> {
        let (vector, dest) = self.parse_request(spec, target)?;
        let (ioapic, pin) = self.program_gsi(spec, IrqMode::Fixed, Some(vector), dest, true)?;
        Ok(IoApicLine {
            manager: self,
            ioapic,
            pin,
        })
    }

    /// The vector and destination to program for a driver's request.
    fn parse_request(
        &self,
        spec: IrqSpec,
        target: IrqTarget,
    ) -> Result<(u8, XApicDest), IoApicError> {
        if self.reserved.contains(&spec.hwirq) {
            return Err(IoApicError::Reserved(spec.hwirq));
        }
        let vector =
            u8::try_from(target.vector).map_err(|_| IoApicError::InvalidVector(target.vector))?;
        let dest = self
            .dests
            .get(target.cpu.value())
            .copied()
            .flatten()
            .ok_or(IoApicError::UnreachableCpu(target.cpu))?;
        Ok((vector, dest))
    }

    fn route_nmi(&self, line: IrqSpec, dest_apic_id: u32) -> Result<(), IoApicError> {
        let dest =
            XApicDest::new(dest_apic_id).ok_or(IoApicError::UnreachableApic(dest_apic_id))?;
        self.program_gsi(line, IrqMode::NonMaskable, None, dest, false)
            .map(drop)
    }

    /// Runs `f` on pin `pin` of I/O APIC `index`, with interrupts disabled.
    fn with_pin<R>(&self, index: usize, pin: u8, f: impl FnOnce(&mut IoApic, u8) -> R) -> R {
        f(&mut self.ioapics.lock()[index].ioapic, pin)
    }

    /// Programs the entry covering `line` and returns its I/O APIC index and pin.
    fn program_gsi(
        &self,
        line: IrqSpec,
        mode: IrqMode,
        vector: Option<u8>,
        dest: XApicDest,
        masked: bool,
    ) -> Result<(usize, u8), IoApicError> {
        let entry = build_entry(line, mode, vector, dest.0);

        let mut list = self.ioapics.lock();
        let (index, pin) = resolve_gsi(
            list.iter().map(|io| (io.info.gsi_base, io.max_entry)),
            line.hwirq,
        )?;
        let ioapic = &mut list[index].ioapic;
        // SAFETY: `resolve_gsi` only returns pins of this I/O APIC, which the lock makes ours.
        unsafe {
            ioapic.set_table_entry(pin, entry);
            if !masked {
                ioapic.enable_irq(pin);
            }
        }
        Ok((index, pin))
    }
}

/// A line [`IoApicManager::route`] programmed: its I/O APIC and pin.
#[derive(Clone, Copy)]
pub struct IoApicLine {
    manager: &'static IoApicManager,
    /// Index into the manager's list, which never shrinks.
    ioapic: usize,
    pin: u8,
}

impl IoApicLine {
    pub(crate) fn set_masked(self, masked: bool) {
        self.manager
            // SAFETY: `route` resolved `pin` on this I/O APIC, which the lock makes ours.
            .with_pin(self.ioapic, self.pin, |ioapic, pin| unsafe {
                if masked {
                    ioapic.disable_irq(pin);
                } else {
                    ioapic.enable_irq(pin);
                }
            });
    }

    /// Masks the line and points it back at the parking vector.
    pub(crate) fn park(self) {
        self.manager
            // SAFETY: `route` resolved `pin` on this I/O APIC, which the lock makes ours.
            .with_pin(self.ioapic, self.pin, |ioapic, pin| unsafe {
                ioapic.set_table_entry(pin, parked());
            });
    }
}

impl core::fmt::Debug for IoApicLine {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("IoApicLine")
            .field("ioapic", &self.ioapic)
            .field("pin", &self.pin)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use alloc::{vec, vec::Vec};

    use proptest::prelude::*;
    use test_host::config;

    use super::*;

    fn trigger() -> impl Strategy<Value = TriggerMode> {
        prop_oneof![Just(TriggerMode::Edge), Just(TriggerMode::Level)]
    }

    fn polarity() -> impl Strategy<Value = Polarity> {
        prop_oneof![Just(Polarity::ActiveHigh), Just(Polarity::ActiveLow)]
    }

    fn spec() -> impl Strategy<Value = IrqSpec> {
        (0..64u32, trigger(), polarity()).prop_map(|(hwirq, trigger, polarity)| IrqSpec {
            hwirq,
            trigger,
            polarity,
        })
    }

    fn manager(
        overrides: Vec<IsaOverride>,
        reserved: Vec<u32>,
        cpus: &[(usize, u32)],
    ) -> IoApicManager {
        IoApicManager {
            ioapics: IrqMutex::new(Vec::new()),
            overrides,
            reserved,
            dests: xapic_dests(
                &cpus
                    .iter()
                    .map(|&(id, apic)| (CpuId::new(id), apic))
                    .collect::<Vec<_>>(),
            ),
        }
    }

    mod resolve_gsi {
        use super::*;

        proptest! {
            #![proptest_config(config())]

            /// A GSI resolves to an I/O APIC whose `[base, base + max_entry]` contains it, at the
            /// offset into it; otherwise there is no controller. Which of several overlapping
            /// controllers wins (a firmware bug) is not pinned.
            #[test]
            fn covering(
                ranges in prop::collection::vec(
                    (prop_oneof![0..40u32, u32::MAX - 30..=u32::MAX], 0..24u8),
                    0..4,
                ),
                gsi in prop_oneof![0..70u32, u32::MAX - 40..=u32::MAX],
            ) {
                let covers = |&(base, max): &(u32, u8)| {
                    gsi >= base && u64::from(gsi) <= u64::from(base) + u64::from(max)
                };
                match resolve_gsi(ranges.iter().copied(), gsi) {
                    Ok((index, pin)) => {
                        prop_assert!(covers(&ranges[index]));
                        prop_assert_eq!(u32::from(pin), gsi - ranges[index].0);
                    }
                    Err(error) => {
                        prop_assert_eq!(error, IoApicError::NoController(gsi));
                        prop_assert!(!ranges.iter().any(covers));
                    }
                }
            }
        }
    }

    mod build_entry {
        use super::*;

        /// Trigger and polarity map onto the redirection flags and the entry starts masked; only a
        /// fixed delivery carries a vector.
        #[test]
        fn flags() {
            for trigger in [TriggerMode::Edge, TriggerMode::Level] {
                for polarity in [Polarity::ActiveHigh, Polarity::ActiveLow] {
                    let line = IrqSpec {
                        hwirq: 4,
                        trigger,
                        polarity,
                    };
                    let mut flags = IrqFlags::MASKED;
                    flags.set(IrqFlags::LEVEL_TRIGGERED, trigger == TriggerMode::Level);
                    flags.set(IrqFlags::LOW_ACTIVE, polarity == Polarity::ActiveLow);

                    let fixed = build_entry(line, IrqMode::Fixed, Some(0x41), 7);
                    let nmi = build_entry(line, IrqMode::NonMaskable, None, 3);
                    assert_eq!((fixed.flags(), fixed.vector()), (flags, 0x41));
                    assert_eq!((nmi.flags(), nmi.vector()), (flags, 0));
                }
            }
        }
    }

    mod manager {
        use super::*;

        /// Each way a request can be invalid is rejected before any I/O APIC is touched.
        #[test]
        fn route_rejects() {
            let m = manager(Vec::new(), vec![9], &[(0, 0), (1, 1), (2, 0xFF), (3, 256)]);
            let line = |hwirq| IrqSpec {
                hwirq,
                trigger: TriggerMode::Edge,
                polarity: Polarity::ActiveHigh,
            };
            let target = |cpu, vector| IrqTarget {
                cpu: CpuId::new(cpu),
                vector,
            };

            let cases = [
                // Reserved by firmware for NMI delivery.
                (line(9), target(0, 0x30), IoApicError::Reserved(9)),
                // Does not fit the 8 bit vector field.
                (line(1), target(0, 0x100), IoApicError::InvalidVector(0x100)),
                (
                    line(1),
                    target(0, u32::MAX),
                    IoApicError::InvalidVector(u32::MAX),
                ),
                // Unknown cpu.
                (
                    line(1),
                    target(9, 0x30),
                    IoApicError::UnreachableCpu(CpuId::new(9)),
                ),
                // The destination is 8 bits wide and 0xFF is broadcast: large x2APIC ids are
                // rejected rather than misrouted.
                (
                    line(1),
                    target(2, 0x30),
                    IoApicError::UnreachableCpu(CpuId::new(2)),
                ),
                (
                    line(1),
                    target(3, 0x30),
                    IoApicError::UnreachableCpu(CpuId::new(3)),
                ),
            ];
            for (spec, target, error) in cases {
                assert_eq!(
                    m.parse_request(spec, target).err(),
                    Some(error),
                    "{spec:?} {target:?}"
                );
            }
        }

        proptest! {
            #![proptest_config(config())]

            /// A firmware override replaces the identity mapping (edge, active high) of its legacy
            /// IRQ. Duplicate overrides (a firmware bug) are not generated.
            #[test]
            fn isa_irq_line(
                overrides in prop::collection::btree_map(0..16u8, spec(), 0..5),
                irq in 0..16u8,
            ) {
                let expected = overrides.get(&irq).copied().unwrap_or(IrqSpec {
                    hwirq: u32::from(irq),
                    trigger: TriggerMode::Edge,
                    polarity: Polarity::ActiveHigh,
                });
                let overrides = overrides
                    .into_iter()
                    .map(|(isa_irq, line)| IsaOverride { isa_irq, line })
                    .collect();
                let line = manager(overrides, Vec::new(), &[]).isa_irq_line(IsaIrq::new(irq).unwrap());
                prop_assert_eq!(line, expected);
            }
        }
    }
}

#[cfg(kernel_test)]
#[allow(
    clippy::expect_used,
    clippy::panic,
    clippy::unwrap_used,
    reason = "test code"
)]
mod ktests {
    use irq_interfaces::{IrqSpec, IrqTarget, Polarity, TriggerMode, x86::IsaIrq};
    use kernel_types::cpu::CpuId;
    use ktest::kernel_test;
    use x2apic::ioapic::{IrqFlags, IrqMode, RedirectionTableEntry};

    use super::{IoApicManager, PARKING_VECTOR};

    fn manager() -> &'static IoApicManager {
        IoApicManager::global().expect("I/O APICs are set up before the tests")
    }

    fn entry(mgr: &IoApicManager, index: usize, pin: u8) -> RedirectionTableEntry {
        // SAFETY: the tests only pass pins this I/O APIC has.
        mgr.with_pin(index, pin, |ioapic, pin| unsafe { ioapic.table_entry(pin) })
    }

    fn is_parked(entry: &RedirectionTableEntry) -> bool {
        matches!(entry.mode(), IrqMode::Fixed)
            && entry.flags() == IrqFlags::MASKED
            && entry.vector() == PARKING_VECTOR
    }

    /// `(index, pin, gsi)` of every pin.
    fn pins(mgr: &IoApicManager) -> impl Iterator<Item = (usize, u8, u32)> {
        let ranges: alloc::vec::Vec<(u32, u8)> = mgr
            .ioapics
            .lock()
            .iter()
            .map(|io| (io.info.gsi_base, io.max_entry))
            .collect();
        ranges
            .into_iter()
            .enumerate()
            .flat_map(|(index, (base, max))| {
                (0..=max).map(move |pin| (index, pin, base + u32::from(pin)))
            })
    }

    /// Only the keyboard (registered at boot) and firmware NMI sources leave the parking spot.
    #[kernel_test]
    fn parked() {
        let mgr = manager();
        let keyboard = mgr.isa_irq_line(IsaIrq::new(1).expect("valid")).hwirq;
        for (index, pin, gsi) in pins(mgr) {
            let entry = entry(mgr, index, pin);
            if gsi == keyboard {
                assert!(
                    !entry.flags().contains(IrqFlags::MASKED),
                    "the keyboard is masked"
                );
                assert_ne!(entry.vector(), PARKING_VECTOR);
            } else if mgr.reserved.contains(&gsi) {
                assert!(matches!(entry.mode(), IrqMode::NonMaskable), "GSI {gsi}");
            } else {
                assert!(is_parked(&entry), "GSI {gsi} is live: {:?}", entry.flags());
            }
        }
    }

    /// `route`, `set_masked` and `park` program exactly the entry they own.
    #[kernel_test]
    fn route_lifecycle() {
        let mgr = manager();
        let (index, pin, gsi) = pins(mgr).last().expect("at least one pin");
        assert!(is_parked(&entry(mgr, index, pin)), "GSI {gsi} is in use");

        let spec = IrqSpec {
            hwirq: gsi,
            trigger: TriggerMode::Level,
            polarity: Polarity::ActiveLow,
        };
        let vector = 0x80;
        let line = mgr
            .route(
                spec,
                IrqTarget {
                    cpu: CpuId::new(0),
                    vector,
                },
            )
            .expect("a free GSI");
        let routed = entry(mgr, index, pin);
        assert!(matches!(routed.mode(), IrqMode::Fixed));
        assert_eq!(u32::from(routed.vector()), vector);
        assert_eq!(Some(routed.dest()), mgr.dests[0].map(|dest| dest.0));
        assert_eq!(
            routed.flags(),
            IrqFlags::MASKED | IrqFlags::LEVEL_TRIGGERED | IrqFlags::LOW_ACTIVE
        );

        // Unmasked only for the read-back: nothing drives this line.
        line.set_masked(false);
        let unmasked = entry(mgr, index, pin).flags();
        line.set_masked(true);
        assert_eq!(unmasked, IrqFlags::LEVEL_TRIGGERED | IrqFlags::LOW_ACTIVE);
        assert_eq!(entry(mgr, index, pin).flags(), routed.flags());

        line.park();
        assert!(is_parked(&entry(mgr, index, pin)));
    }
}
