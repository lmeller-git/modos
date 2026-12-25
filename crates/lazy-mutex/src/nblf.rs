use lock_api::RawMutex;
#[cfg(feature = "alloc")]
use nblf_queue::PooledQueue;
use nblf_queue::{MPMCQueue, StaticQueue, core::AsPackedValue};

use crate::{LazyMutex, MPSCQueue};

/// [`LazyMutex`] with an inline queue of `N` operations.
///
/// `O` must be packable into 48 bits, see [`AsPackedValue`]. Pointers are, with the `unsafe-ptr48`
/// feature of `nblf-queue`.
pub type StaticLazyMutex<R, T, O, const N: usize> = LazyMutex<R, T, StaticQueue<O, N>>;

/// [`LazyMutex`] with a queue of fixed capacity, allocated on construction only.
#[cfg(feature = "alloc")]
pub type PooledLazyMutex<R, T, O> = LazyMutex<R, T, PooledQueue<O>>;

impl<R: RawMutex, T, O: AsPackedValue, const N: usize> StaticLazyMutex<R, T, O, N> {
    /// [`new`](Self::new) for `static`s.
    // loom's atomics are not const.
    #[cfg(not(loom))]
    pub const fn const_new(item: T) -> Self {
        Self::with_queue(item, StaticQueue::new())
    }
}

#[cfg(feature = "alloc")]
impl<R: RawMutex, T, O> PooledLazyMutex<R, T, O> {
    pub fn with_capacity(item: T, capacity: usize) -> Self {
        Self::with_queue(item, PooledQueue::new(capacity))
    }
}

// SAFETY: `MPMCQueue::pop` is safe to call concurrently, including through shared handles.
unsafe impl<Q: MPMCQueue> MPSCQueue for Q {
    type Item = Q::Item;

    fn push(&self, item: Self::Item) -> Result<(), Self::Item> {
        MPMCQueue::push(self, item)
    }

    unsafe fn pop(&self) -> Option<Self::Item> {
        MPMCQueue::pop(self)
    }

    fn len_bound(&self) -> usize {
        // `len` may miss completed pushes, but exceeds the capacity after shrinking.
        self.len().max(self.capacity())
    }
}
