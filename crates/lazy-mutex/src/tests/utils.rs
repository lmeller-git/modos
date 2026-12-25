use alloc::{boxed::Box, collections::VecDeque};

use lock_api::{GuardSend, RawMutex};
#[cfg(feature = "nblf-queue")]
use nblf_queue::core::{AsPackedValue, TruncatedU64};

use super::sync::{
    Mutex,
    atomic::{AtomicBool, Ordering},
    cell::UnsafeCell,
    hint,
};
use crate::{LazyMutex, MPSCQueue, Op};

pub(super) const THREADS: usize = 2;

/// Next expected sequence number of every producer.
pub(super) type Seen = [usize; THREADS];

/// Item `seq` of `producer`. Boxed, so that miri notices lost and duplicated ones.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Item(Box<(usize, usize)>);

pub(super) fn item(producer: usize, seq: usize) -> Item {
    Item(Box::new((producer, seq)))
}

impl Op<Seen> for Item {
    fn apply(self, seen: &mut Seen) {
        let (producer, seq) = *self.0;
        assert_eq!(seq, seen[producer], "lost, duplicated or reordered");
        seen[producer] += 1;
    }
}

// SAFETY: producer and sequence number fit into 16 and 32 bits.
#[cfg(feature = "nblf-queue")]
unsafe impl AsPackedValue for Item {
    const MIN_BIT_WIDTH: usize = 48;

    fn encode(zelf: Self) -> TruncatedU64<Self> {
        let (producer, seq) = *zelf.0;
        TruncatedU64::new(((producer << 32) | seq) as u64)
    }

    unsafe fn decode(raw: TruncatedU64<Self>) -> Self {
        let raw = usize::try_from(raw.read()).unwrap();
        item(raw >> 32, raw & 0xffff_ffff)
    }
}

pub(super) type Lazy<Q> = LazyMutex<Spinlock, Seen, Q>;

pub(super) fn lazy<Q>(queue: Q) -> Lazy<Q> {
    LazyMutex::from_raw_parts(Spinlock(AtomicBool::new(false)), [0; THREADS], queue)
}

/// Defers `item`, making room by locking.
pub(super) fn defer_or_lock<Q: MPSCQueue<Item = Item>>(m: &Lazy<Q>, mut item: Item) {
    while let Err(rejected) = m.defer(item) {
        item = rejected;
        drop(m.lock());
    }
}

pub(super) struct Spinlock(AtomicBool);

// SAFETY: a plain test-and-set lock.
unsafe impl RawMutex for Spinlock {
    type Guard = GuardSend;

    #[allow(clippy::declare_interior_mutable_const)]
    #[cfg(not(loom))]
    const INIT: Self = Self(AtomicBool::new(false));
    #[cfg(loom)]
    const INIT: Self = panic!("loom atomics are not const, use `lazy`");

    fn lock(&self) -> GuardSend {
        loop {
            if let Some(guard) = self.try_lock() {
                return guard;
            }
            hint::spin_loop();
        }
    }

    fn try_lock(&self) -> Option<GuardSend> {
        self.0
            .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_ok()
            .then(GuardSend::new)
    }

    unsafe fn unlock(&self, _: GuardSend) {
        self.0.store(false, Ordering::Release);
    }

    fn is_locked(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
}

/// Queue without concurrent `pop`: loom and miri report one as a data race on `popped`.
pub(super) struct LockedDeque {
    items: Mutex<VecDeque<Item>>,
    popped: UnsafeCell<usize>,
    capacity: usize,
}

// SAFETY: `popped` is only accessed by `pop`, which is never called concurrently.
unsafe impl Sync for LockedDeque {}

impl LockedDeque {
    pub(super) fn new(capacity: usize) -> Self {
        Self {
            items: Mutex::new(VecDeque::new()),
            popped: UnsafeCell::new(0),
            capacity,
        }
    }
}

// SAFETY: `items` is locked for every access, `popped` belongs to the single consumer.
unsafe impl MPSCQueue for LockedDeque {
    type Item = Item;

    fn push(&self, item: Item) -> Result<(), Item> {
        let mut items = self.items.lock().unwrap();
        if items.len() == self.capacity {
            return Err(item);
        }
        items.push_back(item);
        Ok(())
    }

    unsafe fn pop(&self) -> Option<Item> {
        // SAFETY: the caller is the only consumer.
        self.popped.with_mut(|popped| unsafe { *popped += 1 });
        self.items.lock().unwrap().pop_front()
    }

    fn len_bound(&self) -> usize {
        self.items.lock().unwrap().len()
    }
}
