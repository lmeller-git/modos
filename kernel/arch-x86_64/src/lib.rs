#![no_std]
#![feature(abi_x86_interrupt, const_range, const_trait_impl)]

extern crate alloc;
#[cfg(test)]
extern crate std;

use alloc::{boxed::Box, sync::Arc, vec::Vec};
use core::{
    hint::spin_loop,
    num::NonZeroUsize,
    ptr::{self, NonNull, null},
    sync::atomic::{AtomicBool, AtomicPtr, Ordering},
};

use arch_interfaces::{
    cpu::{CpuDataCapability, SmpCapability},
    init::InitCapability,
    interrupt::InterruptHandlerCapability,
    mm::{
        FrameAllocatorCapability,
        FrameDeallocatorCapability,
        MemMapperCapability,
        MemUnmapperCapability,
        TLBFlushCapability,
    },
};
use arch_x86_64_primitives::{CPUData, Primitive};
use boot::{EarlyBootInfo, LateBootInfo, memmap::RegionKind, mp::BootCpu};
use conquer_once::spin::OnceCell;
use core_local::allocate_cls_block;
use early_log::early_println;
use kernel_sync::{IrqMutex, RawSpinMutex};
use kernel_types::{
    cpu::CpuId,
    frame::{FRAME_4KIB_SIZE, PhysMemoryFrame, VirtMemoryFrame},
};
use platform::TargetPlatform;
use x86_64::{
    instructions::interrupts,
    registers::{
        control::{Cr0, Cr3, Cr4, Cr4Flags},
        model_specific::{GsBase, Msr},
    },
    structures::paging::{
        FrameAllocator,
        FrameDeallocator,
        Mapper,
        Page,
        PageTableFlags,
        PhysFrame,
        Size4KiB,
        mapper::{CleanUp, MapperFlush},
    },
};

use crate::{
    frame::X86FrameAllocView,
    gdt::{build_gdt, build_tss, load_gdt_tss},
};

mod apic;
mod conv;
pub(crate) mod frame;
mod gdt;
mod idt;
mod irq;
#[cfg(kernel_test)]
#[allow(
    clippy::expect_used,
    clippy::panic,
    clippy::unwrap_used,
    reason = "test code"
)]
mod ktest_util;
pub(crate) mod mmio;
pub(crate) mod page;
mod stack;

pub use frame::{FrameAllocError, FrameDeallocError};
pub use irq::IrqTargetError;
pub use page::{MapError, UnmapError};

/// Capability provider for x86_64 targets
pub struct X86_64;

/// Spinlock that keeps local interrupts off while held.
pub(crate) type IrqSpinMutex<T> = IrqMutex<RawSpinMutex, X86_64, T>;

pub struct X86_64Init(());

impl InitCapability for X86_64 {
    type InitToken = X86_64Init;

    fn initialize() -> Option<Self::InitToken> {
        static SINGLETON: AtomicBool = AtomicBool::new(false);
        if SINGLETON.swap(true, Ordering::AcqRel) {
            None
        } else {
            Some(X86_64Init(()))
        }
    }

    fn early_init(
        _token: &Self::InitToken,
        boot_info: &EarlyBootInfo<'_>,
    ) -> Result<(), arch_interfaces::init::InitError> {
        early_init(boot_info);
        Ok(())
    }

    fn late_init(
        _token: &Self::InitToken,
        boot_info: &LateBootInfo,
    ) -> Result<(), arch_interfaces::init::InitError> {
        late_init(boot_info);
        Ok(())
    }
}

impl CpuDataCapability for X86_64 {
    fn cpu_count() -> NonZeroUsize {
        Primitive::cpu_count()
    }

    fn my_cpu() -> BootCpu {
        Primitive::my_cpu()
    }

    fn public_data_base() -> *const () {
        Primitive::public_data_base()
    }

    fn public_data_base_of(cpu: CpuId) -> Option<*const ()> {
        Primitive::public_data_base_of(cpu)
    }
}

#[repr(C)]
struct CPUStartupData {
    data: &'static mut CPUData,
    entry: fn() -> !,
    cs: ControlState,
    state: Arc<AtomicBool>,
    gate: Arc<AtomicBool>,
}

struct BSPReleaseData {
    entry: fn() -> !,
    comm: APBringupSync,
    my_cpu: &'static CPUData,
    boot_info: LateBootInfo,
}

#[derive(Clone, Debug)]
struct APBringupSync {
    cores: Vec<Arc<AtomicBool>>,
    gate: Arc<AtomicBool>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct ControlState {
    efer: u64,
    cr0: u64,
    cr4: u64,
    pat: u64,
    cr3: (PhysFrame<Size4KiB>, u16),
}

fn capture_cs() -> ControlState {
    ControlState {
        // SAFETY: every x86_64 CPU has the EFER MSR.
        efer: unsafe { Msr::new(0xC000_0080).read() },
        cr0: Cr0::read_raw(),
        cr4: Cr4::read_raw(),
        // SAFETY: every x86_64 CPU has the PAT MSR.
        pat: unsafe { Msr::new(0x277).read() },
        cr3: Cr3::read_raw(),
    }
}

/// # Safety
///
/// `s` must have been captured on a core with the same features, and its page tables must map the
/// code and stack this core runs on.
unsafe fn apply_cs(s: &ControlState) {
    // SAFETY: the caller guarantees `s` is valid on this core and keeps its code and stack mapped.
    unsafe {
        Msr::new(0xC000_0080).write(s.efer);
        Cr0::write_raw(s.cr0);
        Cr4::write_raw(s.cr4);
        Msr::new(0x277).write(s.pat);
        Cr3::write_raw(s.cr3.0, s.cr3.1);
    }
}

fn comm_init(boot_info: &LateBootInfo) -> APBringupSync {
    APBringupSync {
        cores: boot_info
            .mp_info
            .as_ref()
            .map(|mp_dat| {
                mp_dat
                    .cpus
                    .iter()
                    .filter_map(|cpu| (!cpu.is_bsp).then_some(Arc::new(AtomicBool::new(false))))
                    .collect()
            })
            .unwrap_or_default(),
        gate: Arc::new(AtomicBool::new(false)),
    }
}

impl SmpCapability for X86_64 {
    type InitToken = X86_64Init;

    fn core_release(_token: Self::InitToken, boot_info: LateBootInfo, entry: fn() -> !) -> ! {
        // for each ap processor enumerated in boot_info do
        // allocate a stack for that core and set it up properly
        // allocate GDT and TSS for the core and initialize
        // store ptr to global pagetable such that we can then write it immediately on the new ap
        // wait until bsp is ready
        //
        // I.e. we build a CPUStartupData, pass it to the start_cpu() function of the next core, who will then switch stack, install important structures and busy wait.

        let comm = comm_init(&boot_info);
        // SAFETY: `late_init` pointed `GsBase` at the BSP's leaked `CPUData`.
        let bsp_cpu: &'static CPUData = unsafe { &*GsBase::read().as_ptr() };

        let Some(mp_info) = &boot_info.mp_info else {
            early_println!("No smp");

            let packet = Box::leak(Box::new(BSPReleaseData {
                entry,
                comm,
                my_cpu: bsp_cpu,
                boot_info,
            }));

            bsp_release(packet)
        };

        early_println!("cores: {}", mp_info.cpus.len());

        let cs = capture_cs();

        for (cpu, state) in mp_info
            .cpus
            .iter()
            .filter(|core| !core.is_bsp)
            .zip(comm.cores.iter())
        {
            let data = build_cpu(cpu, bsp_cpu.cls_table);

            let my_packet = Box::leak(Box::new(CPUStartupData {
                data,
                entry,
                cs,
                state: state.clone(),
                gate: comm.gate.clone(),
            }));

            mp_info.start_cpu(
                cpu.logical_id,
                core_startup_trampoline,
                NonNull::from(my_packet).cast(),
            );
        }

        let packet = Box::leak(Box::new(BSPReleaseData {
            entry,
            comm,
            my_cpu: bsp_cpu,
            boot_info,
        }));

        bsp_release(packet)
    }
}

fn bsp_release(packet: &'static mut BSPReleaseData) -> ! {
    // SAFETY: `stack` is the top of the BSP's own mapped, unused stack. `bsp_main` never returns,
    // and the leaked `packet` does not live on the stack left behind.
    unsafe {
        core::arch::asm!(
            "mov rsp, {top}", "xor ebp, ebp", "call {next}", "ud2",
            top = in(reg) packet.my_cpu.stack.as_ptr(),
            next = sym bsp_main, in("rdi") packet,
            options(noreturn),
        );
    }
}

fn core_startup_trampoline(arg: NonNull<()>) -> ! {
    // SAFETY: the kernels tables map everything the bootloaders do.
    unsafe { page::activate() };
    // SAFETY: `core_release` passes a leaked `CPUStartupData` that only this core uses.
    let my_packet = unsafe { arg.cast::<CPUStartupData>().as_mut() };

    // SAFETY: the BSP captured `cs` with the kernel's page tables active, which map this code.
    // `stack` is the top of this core's own mapped, unused stack. `ap_main` never returns, and the
    // leaked `my_packet` does not live on the stack left behind.
    unsafe {
        apply_cs(&my_packet.cs);

        core::arch::asm!(
            "mov rsp, {top}", "xor ebp, ebp", "call {next}", "ud2",
            top = in(reg) my_packet.data.stack.as_ptr(),
            next = sym ap_main, in("rdi") my_packet,
            options(noreturn),
        );
    }
}

static BOOTDATA: OnceCell<LateBootInfo> = OnceCell::uninit();

extern "C" fn bsp_main(packet: &'static mut BSPReleaseData) -> ! {
    // SAFETY: `core_release` leaked `packet` from a `Box` and passed on the only reference.
    let BSPReleaseData {
        entry,
        comm,
        my_cpu: _,
        boot_info,
    } = *unsafe { Box::from_raw(packet as *mut BSPReleaseData) };
    for core in comm.cores.iter() {
        while !core.load(Ordering::Acquire) {
            // TODO: bounded wait per core and one second pass, then note which cores never came up
            spin_loop();
        }
    }
    // At this point we know that all cores including ours have done their init and are on their own stacks, ready for handoff

    // we can reclaim bootloader memory now
    if let Some(memmap) = boot_info.memmap.as_ref() {
        let mut frame_alloc = frame::FRAME_ALLOC
            .get()
            .expect("frame allocator not initialised")
            .lock();
        for region in memmap
            .iter()
            .filter(|region| region.kind() == RegionKind::BootloaderReclaimable)
        {
            frame_alloc.add_region(region.frames());
        }
    }

    BOOTDATA.init_once(|| boot_info);

    comm.gate.store(true, Ordering::Release);
    drop(comm);

    (entry)()
}

extern "C" fn ap_main(my_packet: &'static mut CPUStartupData) -> ! {
    // SAFETY: `core_release` leaked `my_packet` from a `Box` for this core only.
    let CPUStartupData {
        data,
        entry,
        cs: _,
        state,
        gate,
    } = *unsafe { Box::from_raw(my_packet as *mut CPUStartupData) };

    load_gdt_tss(&data.gdt, &data.selectors);

    let my_data_ptr = x86_64::VirtAddr::from_ptr(data as *const CPUData);
    GsBase::write(my_data_ptr);
    data.publish_cls();

    irq::init();
    idt::IDT.get().expect("the BSP built the IDT").load();

    apic::init_ap();

    state.store(true, Ordering::Release);
    while !gate.load(Ordering::Acquire) {
        spin_loop();
    }

    drop(state);
    drop(gate);

    interrupts::enable();
    apic::enable_timer();

    (entry)()
}

impl FrameAllocatorCapability<FRAME_4KIB_SIZE> for X86_64 {
    type Error = FrameAllocError;

    fn allocate() -> Result<PhysMemoryFrame, Self::Error> {
        frame::FRAME_ALLOC
            .get()
            .ok_or(FrameAllocError::NotInitialized)?
            .lock()
            .allocate_frame()
            .map(conv::from_x86_frame)
            .ok_or(FrameAllocError::Exhausted)
    }
}

impl FrameDeallocatorCapability<FRAME_4KIB_SIZE> for X86_64 {
    type Error = FrameDeallocError;

    unsafe fn deallocate(frame: PhysMemoryFrame) -> Result<(), Self::Error> {
        let frames = frame::FRAME_ALLOC
            .get()
            .ok_or(FrameDeallocError::NotInitialized)?;
        // SAFETY: the caller guarantees `frame` is unused.
        unsafe { frames.lock().deallocate_frame(conv::to_x86_frame(frame)) };
        Ok(())
    }
}

struct FrameAllocView<'a, T>(&'a mut T);

// SAFETY: `T` hands out frames that are unused, as `FrameAllocator` requires.
unsafe impl<'a, T> FrameAllocator<Size4KiB> for FrameAllocView<'a, T>
where
    T: arch_interfaces::mm::FrameAllocator<FRAME_4KIB_SIZE>,
{
    fn allocate_frame(&mut self) -> Option<PhysFrame<Size4KiB>> {
        // The mapper API has no room for the cause.
        self.0.allocate().ok().map(conv::to_x86_frame)
    }
}

impl<'a, T> FrameDeallocator<Size4KiB> for FrameAllocView<'a, T>
where
    T: arch_interfaces::mm::FrameDeallocator<FRAME_4KIB_SIZE>,
{
    unsafe fn deallocate_frame(&mut self, frame: PhysFrame<Size4KiB>) {
        // SAFETY: the caller guarantees `frame` is unused.
        unsafe { self.0.deallocate(conv::from_x86_frame(frame)) }
            .expect("page table frames come from the deallocator's allocator");
    }
}

impl MemMapperCapability<FRAME_4KIB_SIZE> for X86_64 {
    type Error = MapError;

    unsafe fn map_to(
        page: VirtMemoryFrame,
        frame: PhysMemoryFrame,
        flags: arch_interfaces::mm::PageFlags,
        frame_allocator: &mut impl arch_interfaces::mm::FrameAllocator<FRAME_4KIB_SIZE>,
    ) -> Result<Self::Flush, Self::Error> {
        let table = page::PAGETABLE.get().ok_or(MapError::NotInitialized)?;
        // SAFETY: the caller guarantees `frame` is unused.
        let flush = unsafe {
            table.lock().map_to(
                conv::to_x86_page(page),
                conv::to_x86_frame(frame),
                page_table_flags(flags),
                &mut FrameAllocView(frame_allocator),
            )
        }?;
        Ok(flush)
    }

    unsafe fn map_to_global(
        page: VirtMemoryFrame,
        frame: PhysMemoryFrame,
        flags: arch_interfaces::mm::PageFlags,
    ) -> Result<Self::Flush, Self::Error> {
        // SAFETY: the caller guarantees `frame` is unused.
        unsafe {
            Self::map_to(
                page,
                frame,
                flags,
                &mut X86FrameAllocView(&mut frame::GlobalFrameAlloc),
            )
        }
    }
}

impl MemUnmapperCapability<FRAME_4KIB_SIZE> for X86_64 {
    type Error = UnmapError;

    fn unmap(
        page: VirtMemoryFrame,
        frame_deallocator: &mut impl arch_interfaces::mm::FrameDeallocator<FRAME_4KIB_SIZE>,
    ) -> Result<(PhysMemoryFrame, Self::Flush), Self::Error> {
        let page = conv::to_x86_page(page);
        let mut table = page::PAGETABLE
            .get()
            .ok_or(UnmapError::NotInitialized)?
            .lock();
        let (frame, flush) = table.unmap(page)?;
        // Frees the tables this left empty. The returned flush (`invlpg`) also drops the
        // paging-structure cache entries for `page`.
        // SAFETY: only this hierarchy references its tables, and the lock is held.
        unsafe {
            table.clean_up_addr_range(
                Page::range_inclusive(page, page),
                &mut FrameAllocView(frame_deallocator),
            );
        }
        Ok((conv::from_x86_frame(frame), flush))
    }
}

impl TLBFlushCapability for X86_64 {
    type Flush = MapperFlush<Size4KiB>;

    fn flush(flush: Self::Flush) {
        flush.flush();
    }
}

impl InterruptHandlerCapability for X86_64 {
    fn enable() {
        Primitive::enable();
    }

    fn disable() {
        Primitive::disable();
    }

    fn is_enabled() -> bool {
        Primitive::is_enabled()
    }

    fn without_interrupts<R>(f: impl FnOnce() -> R) -> R {
        Primitive::without_interrupts(f)
    }
}

fn early_init(boot_info: &EarlyBootInfo<'_>) {
    let hhdm = boot_info.hhdm.expect("the bootloader provides an HHDM");
    let memmap = boot_info
        .memmap
        .expect("the bootloader provides a memory map");
    frame::init_frame_alloc(&memmap, hhdm);
    page::init_pagetable(hhdm, &mut frame::GlobalFrameAlloc);
    init_xmm();
}

fn build_cpu(cpu: &BootCpu, cls_table: &'static [AtomicPtr<u8>]) -> &'static mut CPUData {
    let stack = stack::CORE_STACKS.map(cpu.logical_id.value());
    let tss = build_tss(cpu.logical_id.value());
    let tss = Box::leak(Box::new(tss));
    let (gdt, selectors) = build_gdt(tss);
    let cls = allocate_cls_block();

    let my_data = CPUData {
        self_ptr: null(),
        cpu: *cpu,
        stack,
        gdt,
        selectors,
        tss,
        cls,
        cls_table,
    };

    let my_data = Box::leak(Box::new(my_data));
    my_data.self_ptr = my_data as *const CPUData;
    my_data
}

fn late_init(boot_info: &LateBootInfo) {
    let fallback_bsp = BootCpu {
        logical_id: CpuId::new(0),
        hw_id: apic::cpuid::initial_apic_id() as _,
        is_bsp: true,
    };
    let my_cpu = boot_info
        .mp_info
        .as_ref()
        .map_or(&fallback_bsp, |info| info.cpus.bsp());

    let cpu_count = boot_info.mp_info.as_ref().map_or(1, |info| info.cpus.len());

    let cls_table: &'static [AtomicPtr<u8>] = Box::leak(
        (0..cpu_count)
            .map(|_| AtomicPtr::new(ptr::null_mut()))
            .collect::<Box<_>>(),
    );

    let my_data = build_cpu(my_cpu, cls_table);
    let my_data_ptr = x86_64::VirtAddr::from_ptr(my_data as *mut CPUData);

    GsBase::write(my_data_ptr);
    my_data.publish_cls();
    load_gdt_tss(&my_data.gdt, &my_data.selectors);

    irq::init();
    idt::init_idt();

    apic::timer::init_clock(boot_info.tsc_hz);

    let hhdm = boot_info.hhdm.expect("the bootloader provides an HHDM");
    let rsdp = boot_info.rsdp.expect("the bootloader provides an RSDP");

    // SAFETY: the bootloader provides a valid RSDP, and its HHDM maps the ACPI tables.
    let config = unsafe { TargetPlatform::parse_config(hhdm, rsdp, apic::timer::nanos_since_boot) }
        .expect("failed to discover the platform interrupt topology");

    let bsp_id = apic::init_bsp(config.lapic_phys, &config.lapic_nmi);
    if bsp_id != my_cpu.hw_id {
        early_println!(
            "[WARN] BSP APIC ID {} != bootloader hw_id {}",
            bsp_id,
            my_cpu.hw_id
        );
    }

    let cpu_map: Vec<(CpuId, u32)> = boot_info
        .mp_info
        .as_ref()
        .map(|info| {
            info.cpus
                .iter()
                .map(|cpu| (cpu.logical_id, cpu.hw_id))
                .collect()
        })
        .unwrap_or_else(|| Vec::from([(my_cpu.logical_id, my_cpu.hw_id)]));

    // SAFETY: this is the BSP before interrupts are enabled, after `parse_config` and `init_bsp`.
    // `map_mmio` maps device memory, and `cpu_map` holds the bootloader's APIC ids.
    unsafe {
        TargetPlatform::init_interrupt_controllers(&config, bsp_id, &cpu_map, mmio::map_mmio);
    }

    interrupts::enable();
    apic::enable_timer();
}

fn init_xmm() {
    // SAFETY: every x86_64 CPU supports SSE, and setting these bits only enables it.
    unsafe {
        Cr4::update(|cr4| {
            cr4.insert(Cr4Flags::OSFXSR);
            cr4.insert(Cr4Flags::OSXMMEXCPT_ENABLE);
        });
    }
}

/// Converts to the x86_64 flags
fn page_table_flags(flags: arch_interfaces::mm::PageFlags) -> PageTableFlags {
    PageTableFlags::from_bits_retain(flags.bits())
}

// `PageFlags` uses the hardware bit layout, so the conversion keeps every bit.
const _: () =
    assert!(PageTableFlags::from_bits(arch_interfaces::mm::PageFlags::all().bits()).is_some());

#[cfg(kernel_test)]
#[allow(
    clippy::expect_used,
    clippy::panic,
    clippy::unwrap_used,
    reason = "test code"
)]
mod ktests {
    use alloc::{collections::BTreeSet, vec::Vec};
    use core::sync::atomic::{AtomicUsize, Ordering};

    use arch_interfaces::cpu::CpuDataCapability;
    use core_local::CLSAtomic;
    use kernel_types::cpu::CpuId;
    use ktest::kernel_test;

    use crate::{BOOTDATA, X86_64, apic};

    const CPUS: usize = 3;
    const TEMPLATE: usize = 0x5eed;

    #[core_local::core_local(remote)]
    static PROBE: CLSAtomic<AtomicUsize> = CLSAtomic::new(AtomicUsize::new(TEMPLATE));

    #[kernel_test(cpus = 3)]
    fn cpu_table() {
        assert_eq!(X86_64::cpu_count().get(), CPUS);
        assert!(X86_64::cpus().eq((0..CPUS).map(CpuId::new)));

        let me = X86_64::my_cpu();
        assert!(me.is_bsp);
        assert_eq!(me.logical_id, CpuId::new(0));
        assert_eq!(me.hw_id, apic::cpuid::initial_apic_id());

        let cpus = &BOOTDATA
            .get()
            .and_then(|info| info.mp_info.as_ref())
            .expect("an MP response")
            .cpus;
        assert_eq!(cpus.len(), CPUS);
        assert_eq!(cpus.iter().filter(|cpu| cpu.is_bsp).count(), 1);
        let hw_ids: BTreeSet<u32> = cpus.iter().map(|cpu| cpu.hw_id).collect();
        assert_eq!(hw_ids.len(), CPUS);
        assert!(
            cpus.iter()
                .enumerate()
                .all(|(i, cpu)| cpu.logical_id == CpuId::new(i))
        );
    }

    /// Every core has its own copy of the `.cpu_local` template, published to the others.
    #[kernel_test(cpus = 3)]
    fn core_local_blocks() {
        let bases: Vec<*const ()> = X86_64::cpus()
            .map(|cpu| X86_64::public_data_base_of(cpu).expect("every core published its block"))
            .collect();
        assert_eq!(bases.iter().collect::<BTreeSet<_>>().len(), CPUS);
        assert_eq!(bases[0], X86_64::public_data_base());
        assert_eq!(X86_64::public_data_base_of(CpuId::new(CPUS)), None);
        assert!(PROBE.on(CpuId::new(CPUS)).is_none());

        assert!(core::ptr::eq(
            PROBE.local(),
            PROBE.on(CpuId::new(0)).expect("online")
        ));
        PROBE.local().store(1, Ordering::Relaxed);
        for cpu in 1..CPUS {
            let probe = PROBE.on(CpuId::new(cpu)).expect("online");
            assert_eq!(
                probe.load(Ordering::Relaxed),
                TEMPLATE,
                "cpu {cpu} shares the BSP's copy"
            );
        }
    }
}
