use lock_api::RawMutex;
#[cfg(feature = "alloc")]
use nblf_queue::PooledQueue;
#[cfg(feature = "pool")]
use nblf_queue::PooledStaticQueue;
use nblf_queue::{
    MPMCQueue,
    StaticQueue,
    core::{AsPackedValue, slots::SlotType},
};

use crate::{LazyMutex, MPSCQueue};

/// [`LazyMutex`] with an inline queue of `N` operations.
///
/// `O` must be packable into 48 bits, see [`AsPackedValue`]. Pointers are, with the `unsafe-ptr48`
/// feature of `nblf-queue`, which must be enabled manually.
///
/// If this is impossible consider using a `StaticQueue<O, N, nblf_queue::core::slots::Tagged128>`, or a [`PooledLazyMutex`].
pub type StaticLazyMutex<R, T, O, const N: usize> = LazyMutex<R, T, StaticQueue<O, N>>;

/// [`LazyMutex`] with an inline queue of `N` operations of any type.
#[cfg(feature = "pool")]
pub type PooledStaticLazyMutex<R, T, O, const N: usize> = LazyMutex<R, T, PooledStaticQueue<O, N>>;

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
    /// Constructs a new [`PooledLazyMutex`] using a backing queue with `capacity`.
    pub fn with_capacity(item: T, capacity: usize) -> Self {
        Self::with_queue(item, PooledQueue::new(capacity))
    }
}

// Not for every `MPMCQueue`: resizable ones may hold more than their capacity.
macro_rules! impl_fixed_capacity {
    ($(#[$attr:meta])* [$($generics:tt)*] $queue:ty) => {
        $(#[$attr])*
        // SAFETY: `MPMCQueue::pop` is safe to call concurrently, including through shared handles.
        unsafe impl<$($generics)*> MPSCQueue for $queue {
            type Item = <Self as MPMCQueue>::Item;

            fn push(&self, item: Self::Item) -> Result<(), Self::Item> {
                MPMCQueue::push(self, item)
            }

            unsafe fn pop(&self) -> Option<Self::Item> {
                MPMCQueue::pop(self)
            }

            fn len_bound(&self) -> usize {
                // `MPMCQueue::len` may miss completed pushes.
                self.capacity()
            }
        }
    };
}

impl_fixed_capacity!([O: AsPackedValue, const N: usize, S: SlotType<O>] StaticQueue<O, N, S>);
impl_fixed_capacity!(#[cfg(feature = "pool")] [O, const N: usize] PooledStaticQueue<O, N>);
impl_fixed_capacity!(#[cfg(feature = "alloc")] [O] PooledQueue<O>);
