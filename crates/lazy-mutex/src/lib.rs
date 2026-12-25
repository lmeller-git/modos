//! A mutex whose value can also be updated without taking the lock.
//!
//! [`LazyMutex::defer`] queues an operation and returns; whoever locks next applies it first.
//! Producers never wait for the lock and never apply anything, so interrupt handlers can use it
//! if the queue's `push` is safe there.
//!
//! A guard sees every operation whose `defer` happened before the `lock` that returned it.
//! Operations take effect when applied, in queue order. If nobody locks again they stay queued,
//! so an [`Op`] must not have effects that anything but a guard waits for.
//!
//! ```no_run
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
//! - `nblf-queue` (default): implements [`MPSCQueue`] for the queues of the `nblf-queue` crate and
//!   adds `StaticLazyMutex`, which can be built in a `static`.
//! - `alloc`: adds `PooledLazyMutex`, for operations of any type.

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
/// `apply` runs with the lock held, in the context of whoever took it. It must not lock the same
/// mutex.
pub trait Op<T> {
    fn apply(self, target: &mut T);
}

/// See the [crate docs](crate).
///
/// `R` is the raw lock, `Q` the queue of pending operations.
pub struct LazyMutex<R, T, Q> {
    item: Mutex<R, T>,
    queue: Q,
}

impl<R: RawMutex, T, Q> LazyMutex<R, T, Q> {
    pub fn new(item: T) -> Self
    where
        Q: Default,
    {
        Self::with_queue(item, Q::default())
    }

    pub const fn with_queue(item: T, queue: Q) -> Self {
        Self::from_raw_parts(R::INIT, item, queue)
    }
}

impl<R, T, Q> LazyMutex<R, T, Q> {
    /// For raw locks that cannot be built in const context, such as loom models.
    pub const fn from_raw_parts(raw: R, item: T, queue: Q) -> Self {
        Self {
            item: Mutex::from_raw(raw, item),
            queue,
        }
    }

    /// The queue of pending operations.
    ///
    /// [`MPSCQueue::pop`] requires holding the lock; multi-consumer queues can offer a safe `pop` of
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
    /// [`len_bound`](MPSCQueue::len_bound) in total, so producers cannot keep it busy forever.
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
///
/// Wraps the `lock_api` guard because that one can release and retake the lock without applying
/// pending operations (`MutexGuard::unlocked`, `bump`).
#[must_use = "the lock is released immediately if the guard is dropped"]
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
