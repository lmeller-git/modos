//! `irq` tests over the real arch delivery and I/O APIC routing.

use alloc::{boxed::Box, sync::Arc, vec::Vec};
use core::{
    arch::asm,
    sync::atomic::{AtomicU32, AtomicUsize, Ordering},
};

use arch::{
    TargetArch,
    interface::{cpu::CpuDataCapability, interrupt::IrqDeliveryCapability},
};
use irq::{
    Affinity,
    IrqError,
    IrqHandle,
    IrqHandler,
    IrqNum,
    IrqReturn,
    IrqSpec,
    IrqTarget,
    x86::{IsaIrq, IsaIrqCapability},
};
use kernel_types::cpu::CpuId;
use ktest::kernel_test;
use platform::TargetPlatform;
use x86_64::instructions::port::Port;

const BSP: CpuId = CpuId::new(0);

/// What a handler saw. Handlers only touch atomics: they run in interrupt context.
#[derive(Default)]
struct Probe {
    hits: AtomicUsize,
    irq: AtomicU32,
    cpu: AtomicUsize,
}

impl Probe {
    fn hits(&self) -> usize {
        self.hits.load(Ordering::Acquire)
    }
}

struct Recorder(Arc<Probe>);

impl IrqHandler for Recorder {
    fn handle(&self, irq: IrqNum) -> IrqReturn {
        self.0.irq.store(irq.raw(), Ordering::Relaxed);
        self.0
            .cpu
            .store(TargetArch::my_cpu().logical_id.value(), Ordering::Relaxed);
        self.0.hits.fetch_add(1, Ordering::Release);
        IrqReturn::Handled
    }
}

fn request(spec: IrqSpec, affinity: Affinity) -> Result<(IrqHandle, Arc<Probe>), IrqError> {
    let probe = Arc::new(Probe::default());
    let handle = irq::request_irq(spec, Box::new(Recorder(probe.clone())), affinity)?;
    Ok((handle, probe))
}

/// The PIT's channel 0 line, behind its MADT override (GSI 2 on QEMU).
fn pit_line() -> IrqSpec {
    TargetPlatform::isa_irq(IsaIrq::new(0).expect("valid")).expect("I/O APICs are set up")
}

/// The vector `irq` arrives at: irq numbers are `cpu * MAX_VECTORS + vector`.
fn vector_of(irq: IrqNum) -> u8 {
    u8::try_from(irq.raw() as usize % TargetArch::MAX_VECTORS).expect("x86 vectors fit a byte")
}

/// Allocates every free vector of `cpu`.
fn drain(cpu: CpuId) -> Vec<IrqTarget> {
    core::iter::from_fn(|| TargetArch::alloc_target(Affinity::Cpu(cpu)).ok()).collect()
}

fn free_vectors(cpu: CpuId) -> usize {
    let taken = drain(cpu);
    let count = taken.len();
    taken.into_iter().for_each(TargetArch::free_target);
    count
}

mod soft {
    //! `int n` reaches the IDT stub of vector `n`, like a delivered interrupt.

    use super::asm;

    fn int<const V: u8>() {
        // SAFETY: vector `V` has an IDT handler, which returns with all registers restored.
        unsafe { asm!("int {v}", v = const V) };
    }

    macro_rules! row {
        ($hi:literal) => {
            [
                int::<{ $hi * 16 }> as fn(),
                int::<{ $hi * 16 + 1 }>,
                int::<{ $hi * 16 + 2 }>,
                int::<{ $hi * 16 + 3 }>,
                int::<{ $hi * 16 + 4 }>,
                int::<{ $hi * 16 + 5 }>,
                int::<{ $hi * 16 + 6 }>,
                int::<{ $hi * 16 + 7 }>,
                int::<{ $hi * 16 + 8 }>,
                int::<{ $hi * 16 + 9 }>,
                int::<{ $hi * 16 + 10 }>,
                int::<{ $hi * 16 + 11 }>,
                int::<{ $hi * 16 + 12 }>,
                int::<{ $hi * 16 + 13 }>,
                int::<{ $hi * 16 + 14 }>,
                int::<{ $hi * 16 + 15 }>,
            ]
        };
    }

    static INTS: [[fn(); 16]; 16] = [
        row!(0),
        row!(1),
        row!(2),
        row!(3),
        row!(4),
        row!(5),
        row!(6),
        row!(7),
        row!(8),
        row!(9),
        row!(10),
        row!(11),
        row!(12),
        row!(13),
        row!(14),
        row!(15),
    ];

    /// Raises `vector` on this cpu.
    pub(super) fn raise(vector: u8) {
        INTS[usize::from(vector >> 4)][usize::from(vector & 0xf)]();
    }
}

mod pit {
    //! PIT channel 0 as a real, routed interrupt source.

    use super::Port;

    const CHANNEL0: u16 = 0x40;
    const COMMAND: u16 = 0x43;
    /// Channel 0, lobyte/hibyte, rate generator.
    const RATE: u8 = 0x34;
    /// Channel 0, lobyte/hibyte, one-shot: a single edge after the count, then quiet.
    const ONE_SHOT: u8 = 0x30;
    /// About 1 kHz.
    const DIVISOR: u16 = 1193;

    fn program(mode: u8, count: u16) {
        let [lo, hi] = count.to_le_bytes();
        // SAFETY: only these tests use PIT channel 0, and any mode and count are valid.
        unsafe {
            Port::<u8>::new(COMMAND).write(mode);
            Port::<u8>::new(CHANNEL0).write(lo);
            Port::<u8>::new(CHANNEL0).write(hi);
        }
    }

    pub(super) fn start() {
        program(RATE, DIVISOR);
    }

    pub(super) fn stop() {
        program(ONE_SHOT, 1);
    }
}

/// TSC cycles (uncalibrated, only compared with each other).
fn cycles() -> u64 {
    // SAFETY: every x86_64 CPU has a TSC, readable in ring 0.
    unsafe { core::arch::x86_64::_rdtsc() }
}

/// Spins until `probe` saw `count` more hits; returns the cycles that took.
fn wait_hits(probe: &Probe, count: usize) -> u64 {
    let (start, target) = (cycles(), probe.hits() + count);
    while probe.hits() < target {
        core::hint::spin_loop();
    }
    cycles() - start
}

/// Hits `probe` gets during `window` cycles.
fn hits_during(probe: &Probe, window: u64) -> usize {
    let (start, before) = (cycles(), probe.hits());
    while cycles() - start < window {
        core::hint::spin_loop();
    }
    probe.hits() - before
}

#[kernel_test]
fn soft_dispatch() {
    // The line stays masked: only the soft interrupts arrive.
    let (handle, probe) = request(pit_line(), Affinity::Cpu(BSP)).expect("PIT line is free");
    let vector = vector_of(handle.irq());
    for _ in 0..3 {
        soft::raise(vector);
    }
    assert_eq!(probe.hits(), 3);
    assert_eq!(probe.irq.load(Ordering::Relaxed), handle.irq().raw());
    assert_eq!(probe.cpu.load(Ordering::Relaxed), BSP.value());

    drop(handle);
    soft::raise(vector);
    assert_eq!(probe.hits(), 3, "the handler outlived its handle");

    // The claim went with the handle.
    let (handle, _) = request(pit_line(), Affinity::Cpu(BSP)).expect("PIT line is free again");
    drop(handle);
}

/// Unmask delivers, `mask`/`masked` stop it, dropping the handle stops it for good.
#[kernel_test(cpus = 2, timeout_ms = 20000)]
fn pit_delivery() {
    const HITS: usize = 5;
    pit::start();
    for cpu in [CpuId::new(0), CpuId::new(1)] {
        let (handle, probe) = request(pit_line(), Affinity::Cpu(cpu)).expect("PIT line is free");
        assert_eq!(probe.hits(), 0, "delivered while masked");

        handle.unmask();
        // Long enough for about `4 * HITS` deliveries from here on.
        let window = 4 * wait_hits(&probe, HITS);
        assert_eq!(probe.cpu.load(Ordering::Relaxed), cpu.value(), "wrong cpu");
        assert_eq!(probe.irq.load(Ordering::Relaxed), handle.irq().raw());

        {
            let _masked = handle.masked();
            // One may already be in flight.
            assert!(hits_during(&probe, window) <= 1, "delivered while masked");
        }
        wait_hits(&probe, HITS);

        drop(handle);
        assert!(hits_during(&probe, window) <= 1, "delivered after free");
    }
    pit::stop();
}

#[kernel_test(cpus = 2)]
fn request_errors() {
    let keyboard = TargetPlatform::isa_irq(IsaIrq::new(1).expect("valid")).expect("set up");
    let missing = IrqSpec {
        hwirq: 1000,
        ..pit_line()
    };
    let free = free_vectors(BSP);

    // The keyboard driver holds its line for the kernel's lifetime.
    assert!(
        matches!(request(keyboard, Affinity::Cpu(BSP)), Err(IrqError::AlreadyClaimed(line)) if line == keyboard.hwirq)
    );
    // Failed requests return their claim and vector: they fail the same way twice.
    for _ in 0..2 {
        assert!(matches!(
            request(missing, Affinity::Cpu(BSP)),
            Err(IrqError::Controller(_))
        ));
        assert!(matches!(
            request(pit_line(), Affinity::Cpu(CpuId::new(2))),
            Err(IrqError::Delivery(_))
        ));
    }
    assert_eq!(free_vectors(BSP), free, "a failed request leaked a vector");

    let taken = drain(BSP);
    assert!(matches!(
        request(pit_line(), Affinity::Cpu(BSP)),
        Err(IrqError::Delivery(_))
    ));
    taken.into_iter().for_each(TargetArch::free_target);

    let (handle, _) = request(pit_line(), Affinity::Cpu(BSP)).expect("nothing leaked");
    drop(handle);
}
