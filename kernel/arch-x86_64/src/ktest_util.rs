//! Helpers shared by this crate's in-kernel tests.

use alloc::vec::Vec;
use core::ptr::NonNull;

use boot::memmap::{Region, RegionKind};
use kernel_types::{
    addr::{PhysAddr, VirtAddr},
    frame::{FRAME_4KIB_SIZE, PhysMemoryFrame, VirtMemoryFrame},
    hhdm::Hhdm,
};
use x86_64::{
    registers::control::Cr3,
    structures::paging::{PageTable, PageTableFlags},
};

use crate::{BOOTDATA, conv};

/// Test mappings, one page per `slot`: inside the heap's reserve, far above the mapped heap.
/// Tests unmap what they map.
const SCRATCH_START: usize = 0xffff_c800_0000_0000;

pub(crate) fn scratch_page(slot: usize) -> VirtMemoryFrame {
    VirtMemoryFrame::down(VirtAddr::new(SCRATCH_START + slot * FRAME_4KIB_SIZE))
}

pub(crate) fn hhdm() -> Hhdm {
    BOOTDATA
        .get()
        .and_then(|info| info.hhdm)
        .expect("boot info is kept after core release")
}

/// The HHDM alias of `frame`.
pub(crate) fn hhdm_ptr<T>(frame: PhysMemoryFrame) -> NonNull<T> {
    hhdm().ptr(frame.get()).expect("frame inside the HHDM")
}

pub(crate) fn memmap() -> &'static [Region] {
    BOOTDATA
        .get()
        .and_then(|info| info.memmap.as_deref())
        .expect("the bootloader provides a memory map")
}

/// The kind of the region holding `addr`, if any.
pub(crate) fn region_kind(addr: PhysAddr) -> Option<RegionKind> {
    memmap()
        .iter()
        .find(|region| region.start() <= addr && addr < region.end())
        .map(Region::kind)
}

/// Every page table frame reachable from CR3, the level 4 table included.
pub(crate) fn table_frames() -> Vec<PhysAddr> {
    let root = phys(Cr3::read().0.start_address().as_u64());
    let mut out = Vec::from([root]);
    walk(root, 4, &mut out);
    out
}

fn walk(table: PhysAddr, level: u8, out: &mut Vec<PhysAddr>) {
    if level == 1 {
        return;
    }
    let ptr = hhdm()
        .ptr::<PageTable>(table)
        .expect("page table inside the HHDM");
    // SAFETY: CR3 and the present, non-huge entries below it name live page tables, which the
    // HHDM maps. They are only read.
    let table = unsafe { ptr.as_ref() };
    for entry in table.iter() {
        let flags = entry.flags();
        if !flags.contains(PageTableFlags::PRESENT) || flags.contains(PageTableFlags::HUGE_PAGE) {
            continue;
        }
        let child = phys(entry.addr().as_u64());
        out.push(child);
        walk(child, level - 1, out);
    }
}

fn phys(addr: u64) -> PhysAddr {
    PhysAddr::new(conv::to_usize(addr))
}
