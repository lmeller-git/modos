use conquer_once::spin::OnceCell;
use kernel_types::{addr::PhysAddr, hhdm::Hhdm};
use spin::Mutex;
use x86_64::{
    VirtAddr,
    registers::control::Cr3,
    structures::paging::{OffsetPageTable, PageTable},
};

use crate::conv;

pub(crate) static PAGETABLE: OnceCell<Mutex<OffsetPageTable<'static>>> = OnceCell::uninit();

pub(crate) fn get_pagetable<'a>() -> &'a Mutex<OffsetPageTable<'static>> {
    PAGETABLE.get().expect("page table not initialised")
}

pub(crate) fn init_pagetable(hhdm: Hhdm) {
    let level_4_table = unsafe { active_level_4_table(hhdm) };

    PAGETABLE.init_once(|| unsafe {
        Mutex::new(OffsetPageTable::new(
            level_4_table,
            VirtAddr::new(hhdm.offset() as u64),
        ))
    });
}

// reads current p4 rom cpu (CR3) and returns pointer
unsafe fn active_level_4_table(hhdm: Hhdm) -> &'static mut PageTable {
    let (level_4_table_frame, _) = Cr3::read();
    let phys = PhysAddr::new(conv::to_usize(level_4_table_frame.start_address().as_u64()));
    let mut page_table_ptr = hhdm
        .ptr::<PageTable>(phys)
        .expect("level 4 table outside the HHDM");
    unsafe { page_table_ptr.as_mut() }
}

#[cfg(kernel_test)]
mod ktests {
    use arch_interfaces::mm::{
        FrameAllocatorCapability,
        FrameDeallocatorCapability,
        MemMapperCapability,
        MemUnmapperCapability,
        PageFlags,
        PageTableError,
        TLBFlushCapability,
    };
    use kernel_types::frame::{PhysMemoryFrame, VirtMemoryFrame};
    use ktest::kernel_test;

    use crate::{
        X86_64,
        frame::{X86FrameAllocView, get_frame_alloc},
        ktest_util::{hhdm_ptr, scratch_page},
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
        let flush = unsafe { X86_64::map_to_global(page, frame, flags) }.expect("page unmapped");
        X86_64::flush(flush).expect("local flush");
        (page, frame)
    }

    fn unmap(page: VirtMemoryFrame) -> Result<PhysMemoryFrame, PageTableError> {
        let (frame, flush) =
            X86_64::unmap(page, &mut X86FrameAllocView(&mut *get_frame_alloc().lock()))?;
        X86_64::flush(flush).expect("local flush");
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
        unsafe { page.get().as_mut_ptr::<u64>().write_volatile(PATTERN) };
        // SAFETY: the frame is mapped and owned by this test.
        assert_eq!(unsafe { hhdm_ptr::<u64>(frame).read_volatile() }, PATTERN);

        let other = X86_64::allocate().expect("a free frame");
        assert!(unsafe { X86_64::map_to_global(page, other, RW) }.is_err());
        unsafe { X86_64::deallocate(other) }.expect("frame from the allocator");

        assert_eq!(unmap(page).ok(), Some(frame));
        assert!(unmap(page).is_err());
        unsafe { X86_64::deallocate(frame) }.expect("frame from the allocator");

        // The page can be mapped again once it is free.
        let (page, _) = map(0, RW);
        release(page);
    }

    #[kernel_test(should_panic)]
    fn unmapped_faults() {
        let (page, _) = map(1, RW);
        release(page);
        unsafe { page.get().as_ptr::<u64>().read_volatile() };
    }

    #[kernel_test(should_panic)]
    fn read_only_faults() {
        let (page, frame) = map(2, PageFlags::PRESENT | PageFlags::NO_EXECUTE);
        unsafe { hhdm_ptr::<u64>(frame).write_volatile(PATTERN) };
        assert_eq!(
            unsafe { page.get().as_ptr::<u64>().read_volatile() },
            PATTERN
        );
        unsafe { page.get().as_mut_ptr::<u64>().write_volatile(0) };
    }

    /// Writes `ret` to scratch page `slot`, mapped with `flags`, and calls it.
    fn call_page(slot: usize, flags: PageFlags) -> VirtMemoryFrame {
        let (page, frame) = map(slot, flags);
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
