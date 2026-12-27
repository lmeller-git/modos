use alloc::boxed::Box;
use core::{num::NonZeroUsize, ptr::NonNull};

use kernel_types::{
    addr::{PhysAddr, VirtAddr},
    cpu::CpuId,
    hhdm::Hhdm,
};
use limine::{
    BaseRevision,
    RequestsEndMarker,
    RequestsStartMarker,
    mp::{MP_FLAG_X2APIC, MpInfo},
    paging,
    request::{
        BootloaderInfoRequest,
        ExecutableCmdlineRequest,
        FramebufferRequest,
        HhdmRequest,
        MemmapRequest,
        MpRequest,
        PagingModeRequest,
        RsdpRequest,
        StackSizeRequest,
        TscFrequencyRequest,
    },
};
use spin::Once;

use crate::{
    BootInfoError,
    BootLoaderInfo,
    EarlyBootInfo,
    LateBootInfo,
    cmdline::Cmdline,
    memmap::MemoryMap,
    mp::{CpuEntry, CpuTable, MpBootInfo},
};

/// Sets the base revision to the latest revision supported by the crate.
/// See specification for further info.
/// Be sure to mark all limine requests with #[used], otherwise they may be removed by the compiler.
#[used]
// The .requests section allows limine to find the requests faster and more safely.
#[unsafe(link_section = ".requests")]
static BASE_REVISION: BaseRevision = BaseRevision::with_revision(REVISION);

const BOOT_STACK_SIZE: u64 = 256 * 1024;

#[used]
#[unsafe(link_section = ".requests")]
static STACK_SIZE_REQUEST: StackSizeRequest = StackSizeRequest::new(BOOT_STACK_SIZE);

/// Requested base revision; `build_early_bootinfo` refuses any other.
const REVISION: u64 = BaseRevision::MAX_SUPPORTED;

#[used]
#[unsafe(link_section = ".requests")]
static BOOT_INFO: BootloaderInfoRequest = BootloaderInfoRequest::new();

#[used]
#[unsafe(link_section = ".requests")]
static CMDLINE_REQUEST: ExecutableCmdlineRequest = ExecutableCmdlineRequest::new();

#[used]
#[unsafe(link_section = ".requests")]
static FRAMEBUFFER_REQUEST: FramebufferRequest = FramebufferRequest::new();

// Request a paging mode
#[used]
#[unsafe(link_section = ".requests")]
static PAGING_MODE_REQUEST: PagingModeRequest = PagingModeRequest::new(
    paging::PagingMode::X86_64_4LVL,
    paging::PagingMode::X86_64_4LVL,
    paging::PagingMode::X86_64_4LVL,
);

#[used]
#[unsafe(link_section = ".requests")]
static MP_REQUEST: MpRequest = MpRequest::new(MP_FLAG_X2APIC);

#[used]
#[unsafe(link_section = ".requests")]
static MEMORY_MAP_REQUEST: MemmapRequest = MemmapRequest::new();

#[used]
#[unsafe(link_section = ".requests")]
static HHDM_REQUEST: HhdmRequest = HhdmRequest::new();

#[used]
#[unsafe(link_section = ".requests")]
static RSDP_REQUEST: RsdpRequest = RsdpRequest::new();

#[used]
#[unsafe(link_section = ".requests")]
static TSC_REQUEST: TscFrequencyRequest = TscFrequencyRequest::new();

/// Define the start and end markers for Limine requests.
#[used]
#[unsafe(link_section = ".requests_start_marker")]
static _START_MARKER: RequestsStartMarker = RequestsStartMarker::new();

#[used]
#[unsafe(link_section = ".requests_end_marker")]
static _END_MARKER: RequestsEndMarker = RequestsEndMarker::new();

pub(crate) fn build_early_bootinfo<'a>() -> Result<EarlyBootInfo<'a>, BootInfoError> {
    if !BASE_REVISION.is_supported() {
        return Err(BootInfoError::UnsupportedRevision {
            requested: REVISION,
            actual: BASE_REVISION.actual_revision(),
        });
    }

    let boot_info = BOOT_INFO.response().map(|response| BootLoaderInfo {
        name: response.name(),
        version: response.version(),
    });

    let memmap = MEMORY_MAP_REQUEST.response().map(|response| {
        // SAFETY: crate::Entry is the same repr(C) struct as used in limine
        let entries = unsafe {
            core::mem::transmute::<&[&limine::memmap::Entry], &[&crate::memmap::Entry]>(
                response.entries(),
            )
        };
        MemoryMap::new(entries)
    });

    let cmdline = CMDLINE_REQUEST
        .response()
        .map(|response| Cmdline::new(response.cmdline()));

    let tsc_hz = TSC_REQUEST.response().map(|r| r.frequency);

    let hhdm = HHDM_REQUEST.response().and_then(|response| {
        let offset = NonZeroUsize::new(usize::try_from(response.offset).ok()?)?;
        // SAFETY: Limine maps physical memory at its reported HHDM offset.
        Some(unsafe { Hhdm::new(offset) })
    });

    let rsdp = RSDP_REQUEST
        .response()
        .and_then(|response| rsdp_phys(response.address.addr(), hhdm));

    Ok(EarlyBootInfo {
        hhdm,
        bootloader_info: boot_info,
        rsdp,
        memmap,
        tsc_hz,
        cmdline,
    })
}

/// The RSDP response is physical under base revision 3 and an HHDM address otherwise.
fn rsdp_phys(addr: usize, hhdm: Option<Hhdm>) -> Option<PhysAddr> {
    if addr == 0 {
        None
    } else if REVISION == 3 {
        Some(PhysAddr::new(addr))
    } else {
        hhdm?.to_phys(VirtAddr::new(addr))
    }
}

pub(crate) fn build_late_bootinfo(
    early_boot: &EarlyBootInfo<'_>,
) -> Result<LateBootInfo, BootInfoError> {
    let mp_info = MP_REQUEST
        .response()
        .map(|response| {
            let (cpus, handles) = CpuTable::from_raw(
                response
                    .cpus()
                    .iter()
                    .map(|&info| (u64::from(info.processor_id), info.lapic_id, info)),
                response.bsp_lapic_id,
            )?;
            Ok::<_, BootInfoError>(MpBootInfo {
                flags: response.flags,
                cpus,
                starter: Starter(handles),
            })
        })
        .transpose()?;

    let bootloader_info = early_boot
        .bootloader_info
        .as_ref()
        .map(|info| BootLoaderInfo {
            name: Box::leak(Box::from(info.name)),
            version: Box::leak(Box::from(info.version)),
        });

    Ok(LateBootInfo {
        hhdm: early_boot.hhdm,
        bootloader_info,
        rsdp: early_boot.rsdp,
        memmap: early_boot.memmap.map(|memmap| memmap.regions().collect()),
        mp_info,
        tsc_hz: early_boot.tsc_hz,
        cmdline: early_boot.cmdline.map(Cmdline::leak),
    })
}

/// The entry of every started cpu. A started cpu runs on the bootloaders page tables, which may
/// not map the heap, thus we store it here.
static AP_ENTRY: Once<CpuEntry> = Once::new();

unsafe extern "C" fn ap_trampoline(info: &MpInfo) -> ! {
    let entry = *AP_ENTRY.get().expect("set before the first cpu starts");
    let arg =
        NonNull::new(info.extra_argument() as *mut ()).expect("`start` passes a non-null arg");
    entry(arg)
}

/// Limine's `MpInfo` of every cpu, indexed by logical id.
pub(crate) struct Starter(Box<[&'static MpInfo]>);

impl Starter {
    pub(crate) fn start(&self, cpu: CpuId, entry: CpuEntry, arg: NonNull<()>) {
        _ = *AP_ENTRY.call_once(|| entry);
        self.0[cpu.value()].bootstrap(ap_trampoline, arg.as_ptr() as u64);
    }
}

// `build_early_bootinfo` transmutes limine's entries into ours, and the constants are copies.
const _: () = {
    use core::mem::{align_of, offset_of, size_of};

    use limine::memmap as lim;

    use crate::memmap as ours;

    assert!(size_of::<ours::Entry>() == size_of::<lim::Entry>());
    assert!(align_of::<ours::Entry>() == align_of::<lim::Entry>());
    assert!(offset_of!(ours::Entry, base) == offset_of!(lim::Entry, base));
    assert!(offset_of!(ours::Entry, length) == offset_of!(lim::Entry, length));
    assert!(offset_of!(ours::Entry, type_) == offset_of!(lim::Entry, type_));

    assert!(ours::MEMMAP_USABLE == lim::MEMMAP_USABLE);
    assert!(ours::MEMMAP_RESERVED == lim::MEMMAP_RESERVED);
    assert!(ours::MEMMAP_ACPI_RECLAIMABLE == lim::MEMMAP_ACPI_RECLAIMABLE);
    assert!(ours::MEMMAP_ACPI_NVS == lim::MEMMAP_ACPI_NVS);
    assert!(ours::MEMMAP_BAD_MEMORY == lim::MEMMAP_BAD_MEMORY);
    assert!(ours::MEMMAP_BOOTLOADER_RECLAIMABLE == lim::MEMMAP_BOOTLOADER_RECLAIMABLE);
    assert!(ours::MEMMAP_EXECUTABLE_AND_MODULES == lim::MEMMAP_EXECUTABLE_AND_MODULES);
    assert!(ours::MEMMAP_FRAMEBUFFER == lim::MEMMAP_FRAMEBUFFER);
    assert!(ours::MEMMAP_MAPPED_RESERVED == lim::MEMMAP_MAPPED_RESERVED);
};
