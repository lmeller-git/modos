use conquer_once::spin::OnceCell;
use kernel_types::{addr::PhysAddr, frame::PhysMemoryFrame, hhdm::Hhdm};
use x86_64::{
    VirtAddr,
    registers::control::Cr3,
    structures::paging::{
        FrameAllocator,
        OffsetPageTable,
        PageTable,
        PageTableFlags,
        PhysFrame,
        Size4KiB,
        mapper,
    },
};

use crate::{IrqSpinMutex, conv};

#[derive(Clone, Copy, Debug, thiserror::Error, PartialEq, Eq)]
pub enum MapError {
    #[error("the page table is not initialised")]
    NotInitialized,
    #[error("no frame for a new page table")]
    FrameAllocation,
    #[error("the page is part of a mapped huge page")]
    HugePage,
    #[error("the page is already mapped, requested {requested:?}")]
    AlreadyMapped { requested: PhysMemoryFrame },
}

impl From<mapper::MapToError<Size4KiB>> for MapError {
    fn from(err: mapper::MapToError<Size4KiB>) -> Self {
        use mapper::MapToError;
        match err {
            MapToError::FrameAllocationFailed => Self::FrameAllocation,
            MapToError::ParentEntryHugePage => Self::HugePage,
            MapToError::PageAlreadyMapped(frame) => Self::AlreadyMapped {
                requested: conv::from_x86_frame(frame),
            },
        }
    }
}

#[derive(Clone, Copy, Debug, thiserror::Error, PartialEq, Eq)]
pub enum UnmapError {
    #[error("the page table is not initialised")]
    NotInitialized,
    #[error("the page is part of a mapped huge page")]
    HugePage,
    #[error("the page is not mapped")]
    NotMapped,
    #[error("the page table entry holds the invalid address {0:?}")]
    InvalidFrame(PhysAddr),
}

impl From<mapper::UnmapError> for UnmapError {
    fn from(err: mapper::UnmapError) -> Self {
        match err {
            mapper::UnmapError::ParentEntryHugePage => Self::HugePage,
            mapper::UnmapError::PageNotMapped => Self::NotMapped,
            mapper::UnmapError::InvalidFrameAddress(addr) => {
                Self::InvalidFrame(PhysAddr::new(conv::to_usize(addr.as_u64())))
            }
        }
    }
}

pub(crate) static PAGETABLE: OnceCell<IrqSpinMutex<OffsetPageTable<'static>>> = OnceCell::uninit();

pub(crate) fn get_pagetable<'a>() -> &'a IrqSpinMutex<OffsetPageTable<'static>> {
    PAGETABLE.get().expect("page table not initialised")
}

/// Moves this core onto a copy of the bootloaders page tables in `frames` and manages it.
pub(crate) fn init_pagetable(hhdm: Hhdm, frames: &mut impl FrameAllocator<Size4KiB>) {
    let (boot_root, cr3_flags) = Cr3::read();
    // SAFETY: CR3 names the live hierarchy, which the HHDM maps.
    let root = unsafe { copy_table(hhdm, boot_root, 4, frames) };
    // SAFETY: the copy maps exactly what the live tables map.
    unsafe { Cr3::write(root, cr3_flags) };

    // SAFETY: `root` is the active level 4 table, owned by `PAGETABLE` from here on.
    let level_4_table = unsafe { table(hhdm, root).as_mut() };
    // SAFETY: `level_4_table` is the active table, and the HHDM maps every page table frame at
    // `offset`.
    PAGETABLE.init_once(|| unsafe {
        IrqSpinMutex::new(OffsetPageTable::new(
            level_4_table,
            VirtAddr::new(hhdm.offset() as u64),
        ))
    });
}

/// Loads the kernels global page tables on this core.
///
/// # Safety
///
/// The kernels global page tables must map the code and stack this core runs on.
pub(crate) unsafe fn activate() {
    let table = get_pagetable().lock();
    let root =
        core::ptr::from_ref(table.level_4_table()).addr() as u64 - table.phys_offset().as_u64();
    let root = PhysFrame::containing_address(x86_64::PhysAddr::new(root));
    // SAFETY: the caller guarantees the tables map the code and stack this core runs on.
    unsafe { Cr3::write(root, Cr3::read().1) };
}

/// Copies the level `level` table in `frame` and every table below it into fresh frames.
///
/// # Safety
///
/// `frame` must hold a page table of `level` whose hierarchy the HHDM maps and stays unchanged
/// during the copy.
unsafe fn copy_table(
    hhdm: Hhdm,
    frame: PhysFrame,
    level: u8,
    frames: &mut impl FrameAllocator<Size4KiB>,
) -> PhysFrame {
    let copy = frames
        .allocate_frame()
        .expect("out of memory copying the page tables");
    // SAFETY: the caller guarantees `frame`; `copy` is a fresh frame (zeroed), owned here.
    let (source, target) = unsafe { (table(hhdm, frame).as_ref(), table(hhdm, copy).as_mut()) };
    for (from, to) in source.iter().zip(target.iter_mut()) {
        let flags = from.flags();
        if level > 1
            && flags.contains(PageTableFlags::PRESENT)
            && !flags.contains(PageTableFlags::HUGE_PAGE)
        {
            let child = PhysFrame::containing_address(from.addr());
            // SAFETY: a present, non-huge entry above level 1 names the next table.
            let child = unsafe { copy_table(hhdm, child, level - 1, frames) };
            to.set_addr(child.start_address(), flags);
        } else {
            *to = from.clone();
        }
    }
    copy
}

fn table(hhdm: Hhdm, frame: PhysFrame) -> core::ptr::NonNull<PageTable> {
    let phys = PhysAddr::new(conv::to_usize(frame.start_address().as_u64()));
    hhdm.ptr(phys).expect("page table outside the HHDM")
}

#[cfg(kernel_test)]
#[allow(
    clippy::expect_used,
    clippy::panic,
    clippy::unwrap_used,
    reason = "test code"
)]
mod ktests {
    use alloc::{collections::BTreeSet, vec::Vec};

    use arch_interfaces::mm::{
        FrameAllocator,
        FrameAllocatorCapability,
        FrameDeallocator,
        FrameDeallocatorCapability,
        MemMapperCapability,
        MemUnmapperCapability,
        PageFlags,
        TLBFlushCapability,
    };
    use kernel_types::{
        addr::{PhysAddr, VirtAddr},
        frame::{FRAME_4KIB_SIZE, PhysMemoryFrame, VirtMemoryFrame},
    };
    use ktest::kernel_test;

    use super::{MapError, UnmapError};
    use crate::{
        X86_64,
        frame::{FrameAllocError, FrameDeallocError, GlobalFrameAlloc, X86FrameAllocView},
        ktest_util::{hhdm_ptr, scratch_page, table_frames},
    };

    const RW: PageFlags = PageFlags::PRESENT
        .union(PageFlags::WRITABLE)
        .union(PageFlags::NO_EXECUTE);
    const PATTERN: u64 = 0x5a5a_1234_dead_beef;
    /// `ret`
    const RET: u8 = 0xc3;

    /// Maps scratch page `slot` to a fresh frame.
    fn map(slot: usize, flags: PageFlags) -> (VirtMemoryFrame, PhysMemoryFrame) {
        let page = scratch_page(slot);
        let frame = X86_64::allocate().expect("a free frame");
        // SAFETY: the frame was just allocated, and the scratch page is used by this test only.
        let flush = unsafe { X86_64::map_to_global(page, frame, flags) }.expect("page unmapped");
        X86_64::flush(flush);
        (page, frame)
    }

    fn unmap(page: VirtMemoryFrame) -> Result<PhysMemoryFrame, UnmapError> {
        let (frame, flush) = X86_64::unmap(page, &mut X86FrameAllocView(&mut GlobalFrameAlloc))?;
        X86_64::flush(flush);
        Ok(frame)
    }

    /// Unmaps `page` and frees its frame.
    fn release(page: VirtMemoryFrame) {
        let frame = unmap(page).expect("page mapped");
        // SAFETY: the frame was only reachable through `page`, which is gone.
        unsafe { X86_64::deallocate(frame) }.expect("frame from the allocator");
    }

    #[kernel_test]
    fn map_unmap() {
        let (page, frame) = map(0, RW);
        // SAFETY: `page` is mapped writable and only used here.
        unsafe { page.get().as_mut_ptr::<u64>().write_volatile(PATTERN) };
        // SAFETY: the frame is mapped and owned by this test.
        assert_eq!(unsafe { hhdm_ptr::<u64>(frame).read_volatile() }, PATTERN);

        let other = X86_64::allocate().expect("a free frame");
        // SAFETY: must fail: `page` is mapped. `other` is unused either way.
        let err = unsafe { X86_64::map_to_global(page, other, RW) }.err();
        assert_eq!(err, Some(MapError::AlreadyMapped { requested: other }));
        // SAFETY: allocated above and never mapped.
        unsafe { X86_64::deallocate(other) }.expect("frame from the allocator");

        assert_eq!(unmap(page), Ok(frame));
        assert_eq!(unmap(page), Err(UnmapError::NotMapped));
        // SAFETY: the frame was only reachable through `page`, which is gone.
        unsafe { X86_64::deallocate(frame) }.expect("frame from the allocator");

        // The page can be mapped again once it is free.
        let (page, _) = map(0, RW);
        release(page);
    }

    /// An allocator with nothing left.
    struct Empty;

    impl FrameAllocator<FRAME_4KIB_SIZE> for Empty {
        type Error = FrameAllocError;

        fn allocate(&mut self) -> Result<PhysMemoryFrame, Self::Error> {
            Err(FrameAllocError::Exhausted)
        }
    }

    /// Mapping without a frame for the missing tables fails and leaves the page unmapped.
    #[kernel_test]
    fn no_table_frame() {
        let page = scratch_page(6);
        let frame = X86_64::allocate().expect("a free frame");
        // SAFETY: the frame was just allocated, and the scratch page is used by this test only.
        let err = unsafe { X86_64::map_to(page, frame, RW, &mut Empty) }.err();
        assert_eq!(err, Some(MapError::FrameAllocation));
        assert_eq!(unmap(page), Err(UnmapError::NotMapped));
        // SAFETY: allocated above and never mapped.
        unsafe { X86_64::deallocate(frame) }.expect("frame from the allocator");
    }

    /// The HHDM uses huge pages, which can neither be mapped into nor unmapped by 4 KiB page.
    #[kernel_test]
    fn huge_page() {
        let frame = X86_64::allocate().expect("a free frame");
        let page = VirtMemoryFrame::down(VirtAddr::new(hhdm_ptr::<u8>(frame).addr().get()));
        // SAFETY: must fail: a huge page covers `page`. `frame` is unused either way.
        let err = unsafe { X86_64::map_to_global(page, frame, RW) }.err();
        assert_eq!(err, Some(MapError::HugePage));
        assert_eq!(unmap(page), Err(UnmapError::HugePage));
        // SAFETY: allocated above and never mapped.
        unsafe { X86_64::deallocate(frame) }.expect("frame from the allocator");
    }

    /// Frees, through `X86_64`, and records what `unmap` hands back.
    struct Recording(Vec<PhysMemoryFrame>);

    impl FrameDeallocator<FRAME_4KIB_SIZE> for Recording {
        type Error = FrameDeallocError;

        unsafe fn deallocate(&mut self, frame: PhysMemoryFrame) -> Result<(), Self::Error> {
            self.0.push(frame);
            // SAFETY: the caller guarantees `frame` is unused.
            unsafe { X86_64::deallocate(frame) }
        }
    }

    fn tables() -> BTreeSet<PhysAddr> {
        table_frames().into_iter().collect()
    }

    /// `unmap` frees exactly the page tables its page alone needed.
    #[kernel_test]
    fn unmap_frees_tables() {
        let before = tables();
        let (page, frame) = map(5, RW);
        let created: BTreeSet<_> = tables().difference(&before).copied().collect();
        assert!(!created.is_empty(), "the scratch region already had tables");

        let mut freed = Recording(Vec::new());
        let (unmapped, flush) = X86_64::unmap(page, &mut freed).expect("page mapped");
        X86_64::flush(flush);
        assert_eq!(unmapped, frame);
        // SAFETY: the frame was only reachable through `page`, which is gone.
        unsafe { X86_64::deallocate(frame) }.expect("frame from the allocator");

        assert_eq!(tables(), before);
        let freed: BTreeSet<_> = freed.0.iter().map(|f| f.get()).collect();
        assert_eq!(freed, created);
    }

    #[kernel_test(should_panic)]
    fn unmapped_faults() {
        let (page, _) = map(1, RW);
        release(page);
        // SAFETY: not sound: faults on purpose, and the handler does not return.
        unsafe { page.get().as_ptr::<u64>().read_volatile() };
    }

    #[kernel_test(should_panic)]
    fn read_only_faults() {
        let (page, frame) = map(2, PageFlags::PRESENT | PageFlags::NO_EXECUTE);
        // SAFETY: the frame is owned by this test, and the HHDM maps it writable.
        unsafe { hhdm_ptr::<u64>(frame).write_volatile(PATTERN) };
        assert_eq!(
            // SAFETY: `page` maps the frame initialized above.
            unsafe { page.get().as_ptr::<u64>().read_volatile() },
            PATTERN
        );
        // SAFETY: not sound: faults on purpose, and the handler does not return.
        unsafe { page.get().as_mut_ptr::<u64>().write_volatile(0) };
    }

    /// Writes `ret` to scratch page `slot`, mapped with `flags`, and calls it.
    fn call_page(slot: usize, flags: PageFlags) -> VirtMemoryFrame {
        let (page, frame) = map(slot, flags);
        // SAFETY: `map` just allocated the frame, and the HHDM maps it writable.
        unsafe { hhdm_ptr::<u8>(frame).write_volatile(RET) };
        // SAFETY: the page holds a single `ret`.
        let code: extern "C" fn() = unsafe { core::mem::transmute(page.get().as_ptr::<u8>()) };
        code();
        page
    }

    /// Control for `no_execute_faults`: the same call succeeds without NX.
    #[kernel_test]
    fn executable() {
        release(call_page(3, PageFlags::PRESENT));
    }

    #[kernel_test(should_panic)]
    fn no_execute_faults() {
        call_page(4, PageFlags::PRESENT | PageFlags::NO_EXECUTE);
    }
}
