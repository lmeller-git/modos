//! A mutex whose value can be updated lazily.
//!
//! [`LazyMutex::defer`] queues an operation and returns instead of locking the mutex. The operation will be applied before access to the wrapped `T` is granted.
//! [`LazyMutex::defer`] inherits the wrapped queue's guarantees.
//!
//! A guard sees every operation whose `defer` happened before the `lock` that returned it.
//! Operations take effect when applied, in queue order. If nobody locks again they stay queued,
//! so an [`Op`] should not have side-effects that anything but a guard waits for.
//!
//! ```rust,no_run
//! use lazy_mutex::{LazyMutex, MPSCQueue, Op, lock_api::RawMutex};
//!
//! #[derive(Default)]
//! struct Stats {
//!     received: usize,
//!     errors: usize,
//! }
//!
//! enum Event {
//!     Received(usize),
//!     Error,
//! }
//!
//! impl Op<Stats> for Event {
//!     fn apply(self, stats: &mut Stats) {
//!         match self {
//!             Self::Received(n) => stats.received += n,
//!             Self::Error => stats.errors += 1,
//!         }
//!     }
//! }
//!
//! fn on_interrupt<R, Q>(stats: &LazyMutex<R, Stats, Q>, n: usize)
//! where
//!     R: RawMutex,
//!     Q: MPSCQueue<Item = Event>,
//! {
//!     if let Err(_event) = stats.defer(Event::Received(n)) {
//!         // Full: drop, count or fold the event.
//!     }
//! }
//!
//! fn take<R, Q>(stats: &LazyMutex<R, Stats, Q>) -> Stats
//! where
//!     R: RawMutex,
//!     Q: MPSCQueue<Item = Event>,
//! {
//!     core::mem::take(&mut *stats.lock())
//! }
//! ```
//!
//! # Features
//!
//! - `nblf-queue` (default): implements [`MPSCQueue`] for `nblf_queue::StaticQueue` and adds
//!   `StaticLazyMutex`, which can be built in a `static`.
//! - `pool`: the same for `nblf_queue::PooledStaticQueue` with `PooledStaticLazyMutex`, for
//!   operations of any type, without allocating.
//! - `alloc`: the same for `nblf_queue::PooledQueue` with `PooledLazyMutex`, for operations of any
//!   type.

#![no_std]

#[cfg(test)]
extern crate alloc;
#[cfg(test)]
extern crate std;

#[cfg(feature = "nblf-queue")]
mod nblf;
mod queue;
#[cfg(test)]
mod tests;

use core::ops::{Deref, DerefMut};

pub use lock_api;
use lock_api::{Mutex, MutexGuard, RawMutex};
#[cfg(feature = "nblf-queue")]
pub use nblf::*;
#[cfg(feature = "nblf-queue")]
pub use nblf_queue;
pub use queue::MPSCQueue;

/// An operation on `T` that can be queued.
///
/// `apply` runs with the lock held, in the context of whoever took it.
pub trait Op<T> {
    fn apply(self, target: &mut T);
}

/// A lazy mutex around a `T`.
/// Operations may be deferred instead of taking the lock immediately.
///
/// See the [crate docs](crate).
///
/// `R` is the raw lock, `Q` the queue of pending operations.
pub struct LazyMutex<R, T, Q> {
    item: Mutex<R, T>,
    queue: Q,
}

impl<R: RawMutex, T, Q> LazyMutex<R, T, Q> {
    /// Constructs a new [`LazyMutex`] around `item`.
    pub fn new(item: T) -> Self
    where
        Q: Default,
    {
        Self::with_queue(item, Q::default())
    }

    /// Constructs a new [`LazyMutex`] around an `item` and a `queue`.
    pub const fn with_queue(item: T, queue: Q) -> Self {
        Self::from_raw_parts(R::INIT, item, queue)
    }
}

impl<R, T, Q> LazyMutex<R, T, Q> {
    /// Constructs a new [`LazyMutex`] around an `item`, a `queue` and a `raw` lock.
    pub const fn from_raw_parts(raw: R, item: T, queue: Q) -> Self {
        Self {
            item: Mutex::from_raw(raw, item),
            queue,
        }
    }

    /// The queue of pending operations.
    ///
    /// Note that [`MPSCQueue::pop`] requires holding the lock; multi-consumer queues may offer a safe `pop` of
    /// their own. Between popping an operation and pushing it back, it is invisible to guards.
    pub const fn queue(&self) -> &Q {
        &self.queue
    }
}

impl<R, T, Q> LazyMutex<R, T, Q>
where
    R: RawMutex,
    Q: MPSCQueue<Item: Op<T>>,
{
    /// Queues `op` for the next [`lock`](Self::lock), without touching the lock.
    ///
    /// # Errors
    ///
    /// Returns `op` if the queue is full.
    pub fn defer(&self, op: Q::Item) -> Result<(), Q::Item> {
        self.queue.push(op)
    }

    /// Locks and applies the operations that were pending at that point.
    ///
    /// May also apply operations deferred while it drains, but at most
    /// [`len_bound`](MPSCQueue::len_bound) in total.
    pub fn lock(&self) -> LazyMutexGuard<'_, R, T> {
        self.drained(self.item.lock())
    }

    /// Like [`lock`](Self::lock), but returns `None` if the lock is held.
    pub fn try_lock(&self) -> Option<LazyMutexGuard<'_, R, T>> {
        self.item.try_lock().map(|guard| self.drained(guard))
    }

    /// Applies all pending operations.
    pub fn get_mut(&mut self) -> &mut T {
        let item = self.item.get_mut();
        // SAFETY: `&mut self` excludes other consumers.
        while let Some(op) = unsafe { self.queue.pop() } {
            op.apply(item);
        }
        item
    }

    /// Applies all pending operations.
    pub fn into_inner(mut self) -> T {
        self.get_mut();
        self.item.into_inner()
    }

    fn drained<'a>(&'a self, mut guard: MutexGuard<'a, R, T>) -> LazyMutexGuard<'a, R, T> {
        for _ in 0..self.queue.len_bound() {
            // SAFETY: only popped with the lock held, which `guard` proves.
            let Some(op) = (unsafe { self.queue.pop() }) else {
                break;
            };
            op.apply(&mut guard);
        }
        LazyMutexGuard { guard }
    }
}

/// Exclusive access to the value of a [`LazyMutex`].
#[must_use]
pub struct LazyMutexGuard<'a, R: RawMutex, T> {
    guard: MutexGuard<'a, R, T>,
}

impl<R: RawMutex, T> Deref for LazyMutexGuard<'_, R, T> {
    type Target = T;

    fn deref(&self) -> &T {
        &self.guard
    }
}

impl<R: RawMutex, T> DerefMut for LazyMutexGuard<'_, R, T> {
    fn deref_mut(&mut self) -> &mut T {
        &mut self.guard
    }
}
