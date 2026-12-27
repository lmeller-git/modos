//! Types shared between the x86 backend crates (firmware discovery, local APIC, I/O APIC).

use alloc::vec::Vec;
use core::error::Error;

use kernel_types::addr::PhysAddr;

use crate::{IrqSpec, Polarity, TriggerMode};

/// One I/O APIC as described by firmware.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IoApicInfo {
    pub id: u8,
    pub phys: PhysAddr,
    pub gsi_base: u32,
}

/// A legacy ISA IRQ, `0..16`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct IsaIrq(u8);

impl IsaIrq {
    pub const fn new(raw: u8) -> Option<Self> {
        if raw < 16 { Some(Self(raw)) } else { None }
    }

    pub const fn get(self) -> u8 {
        self.0
    }
}

/// A firmware override for a legacy ISA IRQ.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IsaOverride {
    pub isa_irq: u8,
    pub line: IrqSpec,
}

/// A firmware-described NMI source.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NmiSource {
    pub line: IrqSpec,
}

/// A processor as described by the MADT.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CpuInfo {
    /// ACPI processor UID.
    pub uid: u32,
    /// Local APIC ID.
    pub apic_id: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NmiTarget {
    All,
    Uid(u32),
}

/// A local APIC interrupt pin.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Lint {
    Lint0,
    Lint1,
}

impl Lint {
    /// The pin firmware numbers `raw` (0 or 1).
    pub const fn new(raw: u8) -> Option<Self> {
        match raw {
            0 => Some(Self::Lint0),
            1 => Some(Self::Lint1),
            _ => None,
        }
    }
}

/// "LINT `lint` of `target` is wired to NMI."
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LapicNmi {
    pub target: NmiTarget,
    pub lint: Lint,
    pub trigger: TriggerMode,
    pub polarity: Polarity,
}

#[derive(Clone, Debug, Default)]
pub struct LapicNmiTable {
    pub cpus: Vec<CpuInfo>,
    pub lines: Vec<LapicNmi>,
}

impl LapicNmiTable {
    /// Returns `[LINT0, LINT1]` NMI configurations for the core with this APIC ID.
    pub fn lints_for(&self, apic_id: u32) -> [Option<LapicNmi>; 2] {
        let uid = self
            .cpus
            .iter()
            .find(|c| c.apic_id == apic_id)
            .map(|c| c.uid);

        let mut out = [None; 2];
        for &line in &self.lines {
            let applies = match line.target {
                NmiTarget::All => true,
                NmiTarget::Uid(u) => uid == Some(u),
            };
            if applies {
                out[line.lint as usize] = Some(line);
            }
        }
        out
    }
}

/// Platforms that can resolve legacy ISA IRQs (honouring firmware overrides) to a line.
pub trait IsaIrqCapability {
    type Error: Error + Send + Sync + 'static;

    /// Resolves ISA IRQ `irq`. Defaults to an identity-mapped, edge-triggered, active-high line
    /// when firmware has no override.
    fn isa_irq(irq: IsaIrq) -> Result<IrqSpec, Self::Error>;
}

#[cfg(test)]
mod tests {
    use alloc::vec::Vec;

    use proptest::prelude::*;
    use test_host::config;

    use super::*;

    mod lapic_nmi_table {
        use super::*;

        fn nmi() -> impl Strategy<Value = LapicNmi> {
            (
                prop_oneof![Just(NmiTarget::All), (0..4u32).prop_map(NmiTarget::Uid)],
                prop_oneof![Just(Lint::Lint0), Just(Lint::Lint1)],
                prop_oneof![Just(TriggerMode::Edge), Just(TriggerMode::Level)],
                prop_oneof![Just(Polarity::ActiveHigh), Just(Polarity::ActiveLow)],
            )
                .prop_map(|(target, lint, trigger, polarity)| LapicNmi {
                    target,
                    lint,
                    trigger,
                    polarity,
                })
        }

        proptest! {
            #![proptest_config(config())]

            /// Each LINT gets a line that targets this core (all cores, or its UID) and names that
            /// LINT, if there is one. An unknown APIC id only matches `All` lines. Which of several
            /// matching lines wins is not pinned.
            #[test]
            fn lints_for(
                cpus in prop::collection::btree_map(0..4u32, 0..4u32, 0..4),
                lines in prop::collection::vec(nmi(), 0..8),
                apic_id in 0..5u32,
            ) {
                let uid = cpus.get(&apic_id).copied();
                let cpus = cpus.into_iter().map(|(apic_id, uid)| CpuInfo { uid, apic_id }).collect();
                let table = LapicNmiTable { cpus, lines };

                let got = table.lints_for(apic_id);
                for (index, lint) in [Lint::Lint0, Lint::Lint1].into_iter().enumerate() {
                    let matching: Vec<_> = table.lines.iter().copied().filter(|l| {
                        l.lint == lint
                            && match l.target {
                                NmiTarget::All => true,
                                NmiTarget::Uid(u) => uid == Some(u),
                            }
                    }).collect();
                    match got[index] {
                        Some(line) => prop_assert!(matching.contains(&line)),
                        None => prop_assert!(matching.is_empty()),
                    }
                }
            }
        }
    }
}
