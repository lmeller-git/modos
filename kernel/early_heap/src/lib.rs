#![no_std]

#[cfg(test)]
extern crate alloc;
#[cfg(test)]
extern crate std;

use arch::{
    TargetArch,
    interface::mm::{FrameAllocatorCapability, MemMapperCapability, PageFlags, TLBFlushCapability},
};
use kernel_types::{addr::VirtAddr, frame::VirtMemoryFrame};
use mem_layout::{KERNEL_HEAP_SIZE, KERNEL_HEAP_START};

use crate::linked_list::SafeHeap;

pub mod linked_list {
    use core::{
        alloc::{GlobalAlloc, Layout},
        ptr::{NonNull, null_mut},
    };

    use arch::{TargetArch, interface::interrupt::InterruptHandlerCapability};
    use kernel_sync::{IrqMutex, IrqMutexGuard, RawSpinMutex};
    use linked_list_allocator::Heap;

    pub const fn get_alloc() -> SafeHeap {
        SafeHeap::new()
    }

    /// Heap usable in interrupt context: `I` masks interrupts while it is locked.
    pub struct SafeHeap<I = TargetArch> {
        inner: IrqMutex<RawSpinMutex, I, Heap>,
    }

    impl<I: InterruptHandlerCapability> SafeHeap<I> {
        pub const fn new() -> Self {
            Self {
                inner: IrqMutex::new(Heap::empty()),
            }
        }

        /// # Safety
        /// `heap_bottom` needs to be a valid ptr pointing to unused and mapped virtual memory.
        /// heap size needs to be a valid size of unused memory, that is contiguous mapped free memory after `heap_bottom`.
        pub unsafe fn init(&self, heap_bottom: *mut u8, heap_size: usize) {
            // SAFETY: the caller guarantees `heap_size` unused, mapped bytes at `heap_bottom`.
            unsafe {
                self.inner.lock().init(heap_bottom, heap_size);
            }
        }

        pub fn lock(&self) -> IrqMutexGuard<'_, RawSpinMutex, I, Heap> {
            self.inner.lock()
        }
    }

    impl<I: InterruptHandlerCapability> Default for SafeHeap<I> {
        fn default() -> Self {
            Self::new()
        }
    }

    // SAFETY: the locked `Heap` hands out disjoint blocks that fit their layout, and reports
    // exhaustion as null instead of unwinding.
    unsafe impl<I: InterruptHandlerCapability> GlobalAlloc for SafeHeap<I> {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            match self.lock().allocate_first_fit(layout) {
                Ok(ptr) => ptr.as_ptr(),
                Err(_) => null_mut(),
            }
        }

        unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
            // SAFETY: the `GlobalAlloc` contract: `ptr` came from `alloc` with `layout`, so it is
            // non-null and a live block of this heap.
            unsafe { self.lock().deallocate(NonNull::new_unchecked(ptr), layout) };
        }
    }

    #[cfg(test)]
    mod tests {
        use alloc::{
            alloc::{alloc as host_alloc, dealloc as host_dealloc},
            vec::Vec,
        };

        use proptest::prelude::*;
        use test_host::{FakeIrq, config};

        use super::*;

        #[cfg(any(miri, loom, shuttle))]
        const HEAP: usize = 2 * 1024;
        #[cfg(not(any(miri, loom, shuttle)))]
        const HEAP: usize = 16 * 1024;
        #[cfg(any(miri, loom, shuttle))]
        const OPS: usize = 16;
        #[cfg(not(any(miri, loom, shuttle)))]
        const OPS: usize = 200;

        /// A [`SafeHeap`] over host memory, freed on drop (also when an assertion fails).
        struct TestHeap {
            heap: SafeHeap<FakeIrq>,
            base: *mut u8,
        }

        impl TestHeap {
            const BACKING: Layout = match Layout::from_size_align(HEAP, 4096) {
                Ok(layout) => layout,
                Err(_) => panic!("invalid backing layout"),
            };

            fn new() -> Self {
                // SAFETY: the backing layout is not zero-sized.
                let base = unsafe { host_alloc(Self::BACKING) };
                assert!(!base.is_null());
                let heap = SafeHeap::new();
                // SAFETY: `base` was just allocated with `HEAP` bytes and is used by this heap
                // only.
                unsafe { heap.init(base, HEAP) };
                Self { heap, base }
            }

            /// Allocates `layout`, checking the block is aligned and inside the heap.
            fn alloc(&self, layout: Layout) -> Option<*mut u8> {
                // SAFETY: every layout the tests use has a non-zero size.
                let ptr = unsafe { self.heap.alloc(layout) };
                if ptr.is_null() {
                    return None;
                }
                let (addr, base) = (ptr as usize, self.base as usize);
                assert!(
                    addr.is_multiple_of(layout.align()),
                    "{addr:#x} misaligned for {layout:?}"
                );
                assert!(
                    addr >= base && addr + layout.size() <= base + HEAP,
                    "{addr:#x} outside the heap"
                );
                Some(ptr)
            }

            /// Allocates `layout` until the heap is exhausted.
            fn exhaust(&self, layout: Layout) -> Vec<*mut u8> {
                core::iter::from_fn(|| self.alloc(layout)).collect()
            }
        }

        impl Drop for TestHeap {
            fn drop(&mut self) {
                // SAFETY: allocated in `new` with this layout; the heap is dropped with it.
                unsafe { host_dealloc(self.base, Self::BACKING) };
            }
        }

        fn layout() -> impl Strategy<Value = Layout> {
            (1..512usize, 0..7u32)
                .prop_map(|(size, shift)| Layout::from_size_align(size, 1 << shift).unwrap())
        }

        #[derive(Clone, Copy, Debug)]
        enum Op {
            Alloc(Layout),
            Free(prop::sample::Index),
        }

        proptest! {
            #![proptest_config(config())]

            /// Exhaustion yields null rather than a panic, and freeing everything gives the whole
            /// heap back.
            #[test]
            fn exhaustion_and_reuse(layout in layout()) {
                let heap = TestHeap::new();

                let first = heap.exhaust(layout);
                prop_assert!(!first.is_empty());

                for &ptr in &first {
                    // SAFETY: allocated from this heap with `layout`, and freed once.
                    unsafe { heap.heap.dealloc(ptr, layout) };
                }
                prop_assert_eq!(heap.exhaust(layout).len(), first.len());
            }

            /// Under mixed allocations and frees, live blocks are aligned, inside the heap and
            /// disjoint: each keeps the bytes written to it. Once all are freed the heap serves
            /// as many blocks as a fresh one.
            #[test]
            fn mixed(
                ops in prop::collection::vec(
                    prop_oneof![
                        3 => layout().prop_map(Op::Alloc),
                        2 => any::<prop::sample::Index>().prop_map(Op::Free),
                    ],
                    0..OPS,
                ),
                probe in layout(),
            ) {
                let heap = TestHeap::new();
                let mut live: Vec<(*mut u8, Layout, u8)> = Vec::new();
                let intact = |live: &[(*mut u8, Layout, u8)]| {
                    live.iter().all(|&(ptr, layout, tag)| {
                        // SAFETY: live blocks are `layout.size()` bytes, initialized on allocation.
                        unsafe { core::slice::from_raw_parts(ptr, layout.size()) }.iter().all(|&b| b == tag)
                    })
                };

                for (tag, op) in (0..=u8::MAX).cycle().zip(ops) {
                    match op {
                        Op::Alloc(layout) => {
                            if let Some(ptr) = heap.alloc(layout) {
                                // SAFETY: the block was just allocated with `layout.size()` bytes.
                                unsafe { ptr.write_bytes(tag, layout.size()) };
                                live.push((ptr, layout, tag));
                            }
                        }
                        Op::Free(index) if !live.is_empty() => {
                            let (ptr, layout, _) = live.swap_remove(index.index(live.len()));
                            // SAFETY: allocated from this heap with `layout`, and no longer live.
                            unsafe { heap.heap.dealloc(ptr, layout) };
                        }
                        Op::Free(_) => {}
                    }
                    prop_assert!(intact(&live), "a live block was overwritten");
                }

                for (ptr, layout, _) in live.drain(..) {
                    // SAFETY: allocated from this heap with `layout`, and no longer live.
                    unsafe { heap.heap.dealloc(ptr, layout) };
                }
                prop_assert_eq!(heap.exhaust(probe).len(), TestHeap::new().exhaust(probe).len());
            }
        }
    }
}

pub fn init(alloc: &SafeHeap) {
    let page_range = {
        let heap_start = VirtAddr::new(KERNEL_HEAP_START);
        let heap_end = VirtAddr::new(KERNEL_HEAP_START + KERNEL_HEAP_SIZE);
        let heap_start_page = VirtMemoryFrame::down(heap_start);
        let heap_end_page = VirtMemoryFrame::down(heap_end);
        VirtMemoryFrame::range(heap_start_page, heap_end_page)
    };

    for page in page_range {
        let frame = TargetArch::allocate().expect("out of memory mapping the heap");
        let flags =
            PageFlags::PRESENT | PageFlags::WRITABLE | PageFlags::GLOBAL | PageFlags::NO_EXECUTE;
        // SAFETY: the frame was just allocated, and the heap's pages are mapped only here.
        let flush = unsafe { TargetArch::map_to_global(page, frame, flags) }
            .expect("the heap is mapped once");
        TargetArch::flush(flush);
    }
    // SAFETY: the loop above mapped the whole range, and nothing else uses it.
    unsafe { alloc.init(KERNEL_HEAP_START as *mut u8, KERNEL_HEAP_SIZE) };
}

#[cfg(kernel_test)]
#[allow(
    clippy::expect_used,
    clippy::panic,
    clippy::unwrap_used,
    reason = "test code"
)]
mod ktests {
    extern crate alloc;

    use alloc::{boxed::Box, vec};
    use core::alloc::Layout;

    use ktest::kernel_test;
    use mem_layout::KERNEL_HEAP_SIZE;

    /// Half the heap is one mapped, writable block.
    #[kernel_test]
    fn mapped() {
        let mut block = vec![0u8; KERNEL_HEAP_SIZE / 2];
        block[0] = 1;
        *block.last_mut().expect("non-empty") = 1;
        assert_eq!(block.iter().map(|&b| usize::from(b)).sum::<usize>(), 2);
    }

    /// The global allocator reports exhaustion instead of panicking.
    #[kernel_test]
    fn exhausted() {
        let layout = Layout::from_size_align(KERNEL_HEAP_SIZE + 1, 8).expect("valid layout");
        // SAFETY: the layout is not zero-sized.
        assert!(unsafe { alloc::alloc::alloc(layout) }.is_null());
    }

    #[kernel_test(should_panic)]
    fn not_executable() {
        let code = Box::new(0xc3u8);
        // SAFETY: the box holds a single `ret`.
        let call: extern "C" fn() = unsafe { core::mem::transmute(&raw const *code) };
        call();
    }
}
