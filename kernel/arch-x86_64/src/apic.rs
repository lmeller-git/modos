//! lapic bring-up and lapic timer.

use early_log::early_println;
use irq_interfaces::x86::LapicNmiTable;
use x86_64::instructions::interrupts;

pub(crate) const TICK_PERIOD_MS: u32 = 10;

/// Bring up the lapic on the bsp. Returns its apic ID.
///
/// May panic if the timer has not been initialized.
///
pub(crate) fn init_bsp(lapic_phys: u64, nmi: &LapicNmiTable) -> u32 {
    interrupts::without_interrupts(|| {
        // SAFETY: every x86_64 CPU has the `IA32_APIC_BASE` MSR, and reading it has no side
        // effects.
        let msr_phys = unsafe { x2apic::lapic::xapic_base() };
        if msr_phys != lapic_phys {
            early_println!(
                "[WARN] MADT Lapic {:#x} != IA32_apic_BASE {:#x}; using MSR",
                lapic_phys,
                msr_phys
            );
        }

        lapic::init_global(msr_phys, nmi);
        let bsp_id = lapic::init_core_lapic();
        timer::calibrate_lapic_timer();

        bsp_id
    })
}

/// Bring up the lapic on an ap. Returns its apic ID.
pub(crate) fn init_ap() -> u32 {
    lapic::init_core_lapic()
}

/// Start the periodic timer tick on the calling core.
pub(crate) fn enable_timer() {
    // SAFETY: `init_idt` installed the timer handler, and this core's IDT is loaded.
    unsafe { timer::start_periodic_timer(TICK_PERIOD_MS) };
}

pub(crate) mod lapic {
    use alloc::boxed::Box;
    use core::num::NonZeroUsize;

    use conquer_once::spin::OnceCell;
    use core_local::CLSLazyPtr;
    use early_log::early_println;
    use irq_interfaces::{
        Polarity,
        x86::{LapicNmi, LapicNmiTable},
    };
    use x2apic::lapic::{ErrorFlags, LocalApic, LocalApicBuilder, TimerDivide, TimerMode};
    use x86_64::{PhysAddr, VirtAddr, instructions::interrupts, registers::model_specific::Msr};

    use super::cpuid;
    use crate::{idt::InterruptIndex, mmio::map_no_cache};

    pub(super) const TIMER_DIVIDE: TimerDivide = TimerDivide::Div16;

    const XAPIC_MMIO_LEN: NonZeroUsize = NonZeroUsize::new(0x1000).unwrap();
    /// x2apic registers live at MSR 0x800 + (xapic MMIO offset >> 4).
    const X2APIC_MSR_BASE: u32 = 0x800;

    /// xapic MMIO register offsets.
    mod reg {
        pub(crate) const TPR: u32 = 0x080;
        pub(crate) const ERROR: u32 = 0x280;
        pub(crate) const LVT_LINT0: u32 = 0x350;
        pub(crate) const LVT_LINT1: u32 = 0x360;
        pub(crate) const LVT_ERROR: u32 = 0x370;
    }

    /// LVT entry: delivery mode NMI (100b), unmasked.
    const LVT_NMI_BASE: u32 = 0b100 << 8;
    const LVT_PIN_POLARITY_LOW: u32 = 1 << 13;

    /// The trigger mode bit only applies to fixed delivery: NMIs are always edge triggered
    /// (Intel SDM, LVT), so `nmi.trigger` is not encoded.
    fn lvt_nmi_value(nmi: LapicNmi) -> u32 {
        let mut val = LVT_NMI_BASE;
        if nmi.polarity == Polarity::ActiveLow {
            val |= LVT_PIN_POLARITY_LOW;
        }
        val
    }

    #[derive(Clone, Copy, Debug)]
    enum Mode {
        X2Apic,
        XApic { virt: VirtAddr },
    }

    static MODE: OnceCell<Mode> = OnceCell::uninit();
    static NMI_TABLE: OnceCell<LapicNmiTable> = OnceCell::uninit();

    pub(crate) struct CoreLapic {
        lapic: LocalApic,
        #[expect(dead_code)]
        id: u32,
    }
    // SAFETY: only ever created, stored, and accessed on the owning CPU.
    unsafe impl Send for CoreLapic {}

    #[core_local::core_local]
    static LAPIC: CLSLazyPtr<CoreLapic> = CLSLazyPtr::new();

    /// Parses and stores some information needed for all cores lapics, ...
    pub(super) fn init_global(msr_phys: u64, nmi: &LapicNmiTable) {
        let mode = *MODE.get_or_init(|| {
            if cpuid::has_x2apic() {
                Mode::X2Apic
            } else {
                Mode::XApic {
                    // SAFETY: `msr_phys` is the base of this machine's lapic registers, one page
                    // only we access.
                    virt: unsafe { map_no_cache(PhysAddr::new(msr_phys), XAPIC_MMIO_LEN) },
                }
            }
        });
        early_println!("[apic] local apic mode: {:?}", mode);
        NMI_TABLE.init_once(|| nmi.clone());
    }

    /// Write a lapic register (by xapic MMIO offset) in the active mode.
    ///
    /// # Safety
    ///
    /// `offset` must name a lapic register that exists in both modes, and `value` must be sound to
    /// write to it in the lapic's current state.
    unsafe fn write_reg(offset: u32, value: u32) {
        match MODE.get().expect("local apic mode not initialised") {
            // SAFETY: the caller guarantees the register and value, and x2APIC mode is supported.
            Mode::X2Apic => unsafe {
                Msr::new(X2APIC_MSR_BASE + (offset >> 4)).write(u64::from(value));
            },
            // SAFETY: the caller guarantees the register and value, and `virt` maps the lapic page.
            Mode::XApic { virt } => unsafe {
                virt.as_mut_ptr::<u32>()
                    .byte_add(offset as usize)
                    .write_volatile(value);
            },
        }
    }

    /// Enable the lapic of the calling core. Returns its apic ID.
    pub(super) fn init_core_lapic() -> u32 {
        let mut builder = LocalApicBuilder::new();
        builder
            .timer_vector(InterruptIndex::Timer as usize)
            .error_vector(InterruptIndex::Error as usize)
            .spurious_vector(InterruptIndex::Spurious as usize)
            .timer_mode(TimerMode::OneShot)
            .timer_divide(TIMER_DIVIDE)
            .timer_initial(0);

        if let Some(Mode::XApic { virt }) = MODE.get() {
            builder.set_xapic_base(virt.as_u64());
        }
        let mut lapic = builder.build().expect("failed to build the local apic");

        // SAFETY: `lapic` drives this core's own lapic, and the IDT handles the timer, error and
        // spurious vectors.
        unsafe {
            // Also masks LINT0/LINT1 and the timer.
            lapic.enable();
            lapic.disable_timer();
            // The LVT error entry is masked at reset. Unmask it now that the IDT
            // has an error handler; that handler clears the ESR before EOI.
            write_reg(reg::LVT_ERROR, u32::from(InterruptIndex::Error as u8));
        }
        // SAFETY: the lapic was enabled above.
        let id = unsafe { lapic.id() };

        // SAFETY: the lapic is enabled, and the IDT has an NMI handler for the LINT pins.
        unsafe {
            write_reg(reg::TPR, 0);

            let [lint0, lint1] = NMI_TABLE
                .get()
                .expect("local apic NMI table not initialised")
                .lints_for(id);
            if let Some(nmi) = lint0 {
                write_reg(reg::LVT_LINT0, lvt_nmi_value(nmi));
            }
            if let Some(nmi) = lint1 {
                write_reg(reg::LVT_LINT1, lvt_nmi_value(nmi));
            }
        }

        LAPIC.with(|slot| slot.get_or_init(|| Box::new(CoreLapic { lapic, id })));
        id
    }

    pub(crate) fn with_lapic<R>(f: impl FnOnce(&mut LocalApic) -> R) -> R {
        interrupts::without_interrupts(|| {
            LAPIC.with_mut(|slot| {
                f(&mut slot
                    .get_mut()
                    .expect("the local apic is set up before interrupts are enabled")
                    .lapic)
            })
        })
    }

    #[expect(dead_code)]
    pub(crate) fn lapic_id() -> u32 {
        LAPIC.with(|slot| slot.get().expect("local apic not initialised").id)
    }

    #[inline]
    pub(crate) fn end_interrupt() {
        // SAFETY: the lapic is this core's own and enabled.
        with_lapic(|l| unsafe { l.end_of_interrupt() });
    }

    /// Reads and clears the local APIC error status register.
    pub(crate) fn take_error_flags() -> ErrorFlags {
        // SAFETY: the lapic is this core's own and enabled.
        let flags = with_lapic(|l| unsafe { l.error_flags() });
        // SAFETY: any write to the ESR is valid and only clears it.
        unsafe { write_reg(reg::ERROR, 0) };
        flags
    }

    #[cfg(test)]
    mod tests {
        use irq_interfaces::{
            TriggerMode,
            x86::{Lint, NmiTarget},
        };

        use super::*;

        /// Intel SDM: delivery mode NMI is `100b` at bits 8-10 and polarity-low is bit 13. The
        /// trigger bit (15) stays clear: NMIs are edge triggered whatever firmware says.
        #[test]
        fn lvt_nmi() {
            let cases = [
                (Polarity::ActiveHigh, TriggerMode::Edge, 0x0400),
                (Polarity::ActiveLow, TriggerMode::Edge, 0x2400),
                (Polarity::ActiveHigh, TriggerMode::Level, 0x0400),
                (Polarity::ActiveLow, TriggerMode::Level, 0x2400),
            ];
            for (polarity, trigger, expected) in cases {
                let nmi = LapicNmi {
                    target: NmiTarget::All,
                    lint: Lint::Lint0,
                    trigger,
                    polarity,
                };
                assert_eq!(lvt_nmi_value(nmi), expected, "{polarity:?} {trigger:?}");
            }
        }
    }
}

pub(crate) mod timer {
    //! Time sources: the TSC (monotonic clock) and the Lapic timer (scheduler tick).
    //!
    //! Calibration strategy:
    //! * the TSC is calibrated once, against PIT channel 2, with a bounded wait
    //! * the Lapic timer is then calibrated against the already-calibrated TSC, so the PIT is only
    //!   touched once and this step can be reused unchanged if the TSC source is swapped for
    //!   CPUID 0x15/0x16, HPET or the ACPI PM timer later.

    use core::{
        hint::spin_loop,
        sync::atomic::{AtomicU32, AtomicU64, Ordering},
    };

    use early_log::early_println;
    use x2apic::lapic::{LocalApic, TimerMode};
    use x86_64::instructions::port::Port;

    use super::{
        cpuid,
        lapic::{TIMER_DIVIDE, with_lapic},
    };

    const PIT_HZ: u64 = 1_193_182;
    const TSC_CAL_MS: u64 = 10;
    const LAPIC_CAL_MS: u32 = 10;
    const CAL_TRIALS: usize = 3;
    #[expect(clippy::cast_possible_truncation, reason = "asserted to fit")]
    const PIT_COUNT: u16 = {
        let count = PIT_HZ * TSC_CAL_MS / 1000;
        assert!(count <= u16::MAX as u64);
        count as u16
    };
    /// Give up on the PIT after this many TSC cycles (>= 1 s on any CPU up to 4 GHz, and the
    /// calibration window is only 10 ms).
    const PIT_TIMEOUT_CYCLES: u64 = 4_000_000_000;
    /// Sanity bounds for a calibrated TSC frequency.
    const TSC_HZ_RANGE: core::ops::RangeInclusive<u64> = 50_000_000..=20_000_000_000;

    static TSC_HZ: AtomicU64 = AtomicU64::new(0);
    /// TSC value on the BSP at `init_clock`. Reading `nanos_since_boot` from other cores assumes the
    /// firmware left the TSCs synchronised (true on virtually all invariant-TSC machines).
    pub(crate) static BOOT_TSC: AtomicU64 = AtomicU64::new(0);

    pub(crate) static LAPIC_TICKS_PER_MS: AtomicU32 = AtomicU32::new(0);

    #[inline]
    pub(crate) fn rdtsc_serialized() -> u64 {
        // SAFETY: every x86_64 CPU has SSE2 (`lfence`) and a TSC, readable in ring 0.
        unsafe {
            core::arch::x86_64::_mm_lfence();
            let t = core::arch::x86_64::_rdtsc();
            core::arch::x86_64::_mm_lfence();
            t
        }
    }

    /// Start the monotonic clock: record the boot TSC and calibrate its frequency.
    pub(crate) fn init_clock(tsc_hz: Option<u64>) {
        BOOT_TSC.store(rdtsc_serialized(), Ordering::Relaxed);
        let hz = if let Some(tsc_hz) = tsc_hz {
            tsc_hz
        } else {
            if !cpuid::has_invariant_tsc() {
                early_println!("[WARN] TSC is not invariant: nanos_since_boot() may drift or jump");
            }
            if !cpuid::has_arat() {
                early_println!("[WARN] no ARAT: the Lapic timer may stop in deep C-states");
            }

            let hz = calibrate_tsc_with_pit()
                .expect("TSC calibration failed: PIT channel 2 did not complete");
            if !TSC_HZ_RANGE.contains(&hz) {
                early_println!("[WARN]: implausible calibrated tsc frequency: {}", hz);
            }
            hz
        };

        TSC_HZ.store(hz, Ordering::Release);
        early_println!("[timer] TSC: {} MHz", hz / 1_000_000);
    }

    /// Nanoseconds since `init_clock`.
    ///
    /// Assumes previous call to `init_clock`.
    pub(crate) fn nanos_since_boot() -> u64 {
        let hz = TSC_HZ.load(Ordering::Acquire);

        let ticks = rdtsc_serialized().wrapping_sub(BOOT_TSC.load(Ordering::Relaxed));

        ticks_to_nanos(ticks, hz)
    }

    /// Converts `ticks` at `hz` to nanoseconds, saturating at `u64::MAX` (after ~584 years).
    /// A clock that was never started (`hz == 0`) reads 0.
    fn ticks_to_nanos(ticks: u64, hz: u64) -> u64 {
        if hz == 0 {
            return 0;
        }
        let secs = ticks / hz;
        let rem = ticks % hz;
        // `rem < hz`, so the fraction is below 1e9; `u128` keeps `rem * 1e9` exact for any `hz`.
        #[expect(clippy::cast_possible_truncation, reason = "below 1e9")]
        let frac = (u128::from(rem) * 1_000_000_000 / u128::from(hz)) as u64;
        secs.saturating_mul(1_000_000_000).saturating_add(frac)
    }

    /// One PIT measurement: TSC cycles elapsed during `PIT_COUNT` PIT ticks, or `None` on timeout.
    fn pit_measure_tsc_once() -> Option<u64> {
        let mut port_b = Port::<u8>::new(0x61);
        let mut cmd = Port::<u8>::new(0x43);
        let mut ch2 = Port::<u8>::new(0x42);

        // SAFETY: only the BSP touches these PIT channel 2 and port 0x61 registers, during boot.
        // Bits of port 0x61 other than the gate and speaker are preserved.
        unsafe {
            let b = port_b.read() & !0x03; // GATE2 = 0, speaker off
            port_b.write(b);
            cmd.write(0xb0); // channel 2, lobyte/hibyte, mode 0, binary
            let [lo, hi] = PIT_COUNT.to_le_bytes();
            ch2.write(lo);
            ch2.write(hi);

            port_b.write(b | 0x01); // raise GATE2: start counting
            let t0 = rdtsc_serialized();

            let result = loop {
                if port_b.read() & 0x20 != 0 {
                    // OUT2 went high: count expired.
                    break Some(rdtsc_serialized().wrapping_sub(t0));
                }
                if rdtsc_serialized().wrapping_sub(t0) > PIT_TIMEOUT_CYCLES {
                    break None;
                }
                spin_loop();
            };

            port_b.write(b); // gate low again
            result
        }
    }

    fn calibrate_tsc_with_pit() -> Option<u64> {
        let mut samples = [0u64; CAL_TRIALS];
        for sample in &mut samples {
            *sample = pit_measure_tsc_once()?;
        }
        samples.sort_unstable();
        Some(samples[CAL_TRIALS / 2] * PIT_HZ / u64::from(PIT_COUNT))
    }

    /// Count Lapic timer ticks over `window_tsc` TSC cycles.
    ///
    /// # Safety
    ///
    /// `l` must be the enabled lapic of this core, with its timer not otherwise in use.
    unsafe fn measure_lapic_once(l: &mut LocalApic, window_tsc: u64) -> u32 {
        // SAFETY: the caller guarantees `l` is this core's enabled lapic with a free timer.
        unsafe {
            // A masked LVT still counts down; we only need the counter, not interrupts.
            l.disable_timer();
            l.set_timer_mode(TimerMode::OneShot);
            l.set_timer_divide(TIMER_DIVIDE);

            let t0 = rdtsc_serialized();
            l.set_timer_initial(u32::MAX);
            while rdtsc_serialized().wrapping_sub(t0) < window_tsc {
                spin_loop();
            }
            let remaining = l.timer_current();
            l.set_timer_initial(0);
            u32::MAX - remaining
        }
    }

    /// Calibrate the Lapic timer of the BSP against the TSC. APs reuse the result.
    ///
    /// assumes `init_clock` has run.
    pub(crate) fn calibrate_lapic_timer() {
        let tsc_hz = TSC_HZ.load(Ordering::Acquire);

        let window_tsc = tsc_hz * u64::from(LAPIC_CAL_MS) / 1000;

        let mut samples = [0u32; CAL_TRIALS];
        with_lapic(|l| {
            for sample in &mut samples {
                // SAFETY: `l` is this core's enabled lapic, and its timer is only started later.
                *sample = unsafe { measure_lapic_once(l, window_tsc) };
            }
        });
        samples.sort_unstable();

        let per_ms = samples[CAL_TRIALS / 2] / LAPIC_CAL_MS;
        assert!(per_ms != 0, "Lapic timer calibration failed");
        LAPIC_TICKS_PER_MS.store(per_ms, Ordering::Release);
        early_println!("[timer] Lapic timer: {} ticks/ms (divide 16)", per_ms);
    }

    /// Start the periodic tick on the calling core.
    ///
    /// # Safety
    ///
    /// The caller must have a handler installed for the timer vector.
    pub(super) unsafe fn start_periodic_timer(period_ms: u32) {
        let per_ms = LAPIC_TICKS_PER_MS.load(Ordering::Acquire);
        let count = per_ms.checked_mul(period_ms).expect("timer count overflow");
        assert!(count != 0);

        // SAFETY: `l` is this core's enabled lapic, and the caller guarantees a timer handler.
        with_lapic(|l| unsafe {
            l.set_timer_mode(TimerMode::Periodic);
            l.set_timer_divide(TIMER_DIVIDE);
            l.set_timer_initial(count);
            l.enable_timer();
        });
    }

    #[cfg(test)]
    mod tests {
        use proptest::prelude::*;
        use test_host::config;

        use super::*;

        proptest! {
            #![proptest_config(config())]

            /// Matches exact `u128` arithmetic, saturated to `u64`, for any tick count and
            /// frequency; an unstarted clock (`hz == 0`) reads 0.
            #[test]
            fn nanos(
                hz in prop_oneof![Just(0u64), 1..=20_000_000_000u64, any::<u64>()],
                ticks in prop_oneof![any::<u64>(), u64::MAX - 1000..=u64::MAX],
            ) {
                let expected = match hz {
                    0 => 0,
                    _ => (u128::from(ticks) * 1_000_000_000 / u128::from(hz)).min(u64::MAX.into()),
                };
                prop_assert_eq!(u128::from(ticks_to_nanos(ticks, hz)), expected);
            }
        }
    }

    #[cfg(kernel_test)]
    mod ktests {
        use core::sync::atomic::Ordering;

        use ktest::kernel_test;

        use super::nanos_since_boot;
        use crate::{apic::TICK_PERIOD_MS, irq::TOTAL_TIMER_TICKS};

        const NANOS_PER_TICK: u64 = TICK_PERIOD_MS as u64 * 1_000_000;
        const WINDOW_NANOS: u64 = 200_000_000;

        fn ticks() -> u64 {
            TOTAL_TIMER_TICKS.load(Ordering::Relaxed)
        }

        /// Spins for `nanos` of clock time.
        fn wait(nanos: u64) {
            let start = nanos_since_boot();
            while nanos_since_boot() - start < nanos {
                core::hint::spin_loop();
            }
        }

        /// The tick rate matches the clock. With one cpu, all ticks are the BSP's.
        #[kernel_test(cpus = 1)]
        fn paced() {
            let before = ticks();
            wait(WINDOW_NANOS);
            let ticked = (ticks() - before) * NANOS_PER_TICK;
            assert!(
                (WINDOW_NANOS / 2..=WINDOW_NANOS * 2).contains(&ticked),
                "{ticked} ns of ticks in {WINDOW_NANOS} ns"
            );
        }

        /// The clock starts in `init_clock`, shortly before the tick (about 60 ms under QEMU),
        /// not at TSC reset.
        #[kernel_test(cpus = 1)]
        fn epoch() {
            const SLACK: u64 = 300_000_000;
            wait(WINDOW_NANOS);
            let ticked = ticks() * NANOS_PER_TICK;
            let nanos = nanos_since_boot();
            assert!(nanos >= ticked, "the tick ran before the clock started");
            assert!(
                nanos - ticked < SLACK,
                "clock {nanos} ns, ticks {ticked} ns"
            );
        }
    }
}

pub(crate) mod cpuid {
    use raw_cpuid::CpuId;

    pub(crate) fn has_x2apic() -> bool {
        CpuId::new()
            .get_feature_info()
            .is_some_and(|f| f.has_x2apic())
    }

    pub(crate) fn has_invariant_tsc() -> bool {
        CpuId::new()
            .get_advanced_power_mgmt_info()
            .is_some_and(|apm| apm.has_invariant_tsc())
    }

    pub(crate) fn has_arat() -> bool {
        CpuId::new()
            .get_thermal_power_info()
            .is_some_and(|tp| tp.has_arat())
    }

    pub(crate) fn initial_apic_id() -> u32 {
        let cpuid = CpuId::new();
        if let Some(mut topo) = cpuid.get_extended_topology_info()
            && let Some(level) = topo.next()
        {
            return level.x2apic_id();
        }
        cpuid
            .get_feature_info()
            .map_or(0, |f| u32::from(f.initial_local_apic_id()))
    }
}
