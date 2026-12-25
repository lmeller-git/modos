// shuttle only runs the concurrent tests.
#![cfg_attr(shuttle, allow(dead_code))]

use core::cell::Cell;

use super::{
    sync::{
        atomic::{AtomicUsize, Ordering},
        thread::scope,
    },
    utils::{Item, THREADS, defer_or_lock, item, lazy},
};
use crate::MPSCQueue;

#[cfg(any(miri, shuttle))]
const COUNT: usize = 20;
#[cfg(not(any(miri, shuttle)))]
const COUNT: usize = 50_000;

/// Deferring under a guard leaves its value alone; the next guard sees it after the guard's edits.
pub(super) fn deferred<Q: MPSCQueue<Item = Item>>(q: Q) {
    let m = lazy(q);
    for round in 0..10 {
        let mut guard = m.lock();
        assert_eq!(*guard, [2 * round, round]);
        m.defer(item(0, 2 * round)).unwrap();
        m.defer(item(0, 2 * round + 1)).unwrap();
        assert!(m.try_lock().is_none());
        assert_eq!(*guard, [2 * round, round]);
        guard[1] += 1;
    }
    assert_eq!(*m.try_lock().unwrap(), [20, 10]);
}

/// A full queue hands the operation back until somebody locks.
pub(super) fn full<Q: MPSCQueue<Item = Item>>(q: Q, capacity: usize) {
    let m = lazy(q);
    for round in 0..3 {
        for i in 0..capacity {
            m.defer(item(0, round * capacity + i)).unwrap();
        }
        assert_eq!(m.defer(item(1, 42)), Err(item(1, 42)));
        assert_eq!(*m.lock(), [(round + 1) * capacity, 0]);
    }
}

/// Access without locking applies pending operations too.
pub(super) fn owned<Q: MPSCQueue<Item = Item>>(q: Q) {
    let mut m = lazy(q);
    m.defer(item(0, 0)).unwrap();
    m.defer(item(0, 1)).unwrap();
    assert_eq!(*m.get_mut(), [2, 0]);
    m.defer(item(0, 2)).unwrap();
    m.defer(item(1, 0)).unwrap();
    assert_eq!(m.into_inner(), [3, 1]);
}

/// Producers that refill the queue as fast as it drains do not keep `lock` busy.
pub(super) fn bounded() {
    const BOUND: usize = 4;

    struct Refilling(Cell<usize>);

    // SAFETY: not `Sync`.
    unsafe impl MPSCQueue for Refilling {
        type Item = Item;

        fn push(&self, item: Item) -> Result<(), Item> {
            Err(item)
        }

        unsafe fn pop(&self) -> Option<Item> {
            let seq = self.0.replace(self.0.get() + 1);
            assert!(seq < 10 * BOUND, "drain does not end");
            Some(item(0, seq))
        }

        fn len_bound(&self) -> usize {
            BOUND
        }
    }

    let m = lazy(Refilling(Cell::new(0)));
    assert_eq!(*m.lock(), [BOUND, 0]);
    assert_eq!(*m.try_lock().unwrap(), [2 * BOUND, 0]);
}

/// Every operation is applied once, in the order its producer deferred it.
pub(super) fn mpsc<Q: MPSCQueue<Item = Item> + Sync>(q: Q) {
    let m = lazy(q);
    scope(|scope| {
        for p in 0..THREADS {
            let m = &m;
            scope.spawn(move || {
                for i in 0..COUNT {
                    defer_or_lock(m, item(p, i));
                }
            });
        }
    });
    assert_eq!(m.into_inner(), [COUNT; THREADS]);
}

/// A guard sees every operation whose `defer` happened before the `lock`, on any thread.
pub(super) fn visible<Q: MPSCQueue<Item = Item> + Sync>(q: Q) {
    let m = lazy(q);
    let deferred = [const { AtomicUsize::new(0) }; THREADS];
    let check = || {
        let before: [_; THREADS] = core::array::from_fn(|p| deferred[p].load(Ordering::Acquire));
        let seen = *m.lock();
        for p in 0..THREADS {
            assert!(seen[p] >= before[p], "{seen:?} misses some of {before:?}");
        }
    };

    scope(|scope| {
        for p in 0..THREADS {
            let (m, deferred, check) = (&m, &deferred, &check);
            scope.spawn(move || {
                for i in 0..COUNT {
                    defer_or_lock(m, item(p, i));
                    deferred[p].store(i + 1, Ordering::Release);
                    if i % 4 == p {
                        check();
                    }
                }
            });
        }
        scope.spawn(|| {
            for _ in 0..COUNT {
                check();
            }
        });
    });
    assert_eq!(m.into_inner(), [COUNT; THREADS]);
}
