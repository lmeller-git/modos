use alloc::vec::Vec;

use loom::{
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    thread,
};

use super::utils::{Item, Lazy, LockedDeque, THREADS, defer_or_lock, item, lazy};
use crate::MPSCQueue;

/// Runs `f(p)` for every producer and `main` concurrently, then expects `count` items of each.
fn run<Q>(new: fn() -> Q, count: usize, f: fn(&Lazy<Q>, usize), main: fn(&Lazy<Q>))
where
    Q: MPSCQueue<Item = Item> + Send + Sync + 'static,
{
    loom::model(move || {
        let m = Arc::new(lazy(new()));
        let producers: Vec<_> = (0..THREADS)
            .map(|p| {
                let m = m.clone();
                thread::spawn(move || f(&m, p))
            })
            .collect();
        main(&m);
        for t in producers {
            t.join().unwrap();
        }
        assert_eq!(*m.lock(), [count; THREADS]);
    });
}

/// Producers lock to make room.
fn mpsc<Q>(new: fn() -> Q)
where
    Q: MPSCQueue<Item = Item> + Send + Sync + 'static,
{
    run(
        new,
        2,
        |m, p| {
            for i in 0..2 {
                defer_or_lock(m, item(p, i));
            }
        },
        |_| {},
    );
}

/// A producer that can lock sees its own operation.
fn submit<Q>(new: fn() -> Q)
where
    Q: MPSCQueue<Item = Item> + Send + Sync + 'static,
{
    run(
        new,
        1,
        |m, p| {
            m.defer(item(p, 0)).unwrap();
            if let Some(seen) = m.try_lock() {
                assert_eq!(seen[p], 1);
            }
        },
        |m| drop(m.lock()),
    );
}

/// A guard sees what other threads deferred before the `lock`.
fn visible<Q>(new: fn() -> Q)
where
    Q: MPSCQueue<Item = Item> + Send + Sync + 'static,
{
    loom::model(move || {
        let m = Arc::new(lazy(new()));
        let deferred = Arc::new([AtomicUsize::new(0), AtomicUsize::new(0)]);
        let producers: Vec<_> = (0..THREADS)
            .map(|p| {
                let (m, deferred) = (m.clone(), deferred.clone());
                thread::spawn(move || {
                    for i in 0..2 {
                        m.defer(item(p, i)).unwrap();
                        deferred[p].store(i + 1, Ordering::Release);
                    }
                })
            })
            .collect();
        let before = [0, 1].map(|p: usize| deferred[p].load(Ordering::Acquire));
        let seen = *m.lock();
        assert!((0..THREADS).all(|p| seen[p] >= before[p]));
        for t in producers {
            t.join().unwrap();
        }
    });
}

mod locked_deque {
    use super::*;

    #[test]
    fn mpsc_impl() {
        mpsc(|| LockedDeque::new(1));
    }

    #[test]
    fn submit_impl() {
        submit(|| LockedDeque::new(2));
    }

    #[test]
    fn visible_impl() {
        visible(|| LockedDeque::new(4));
    }
}

#[cfg(feature = "nblf-queue")]
mod static_queue {
    use nblf_queue::StaticQueue;

    use super::*;

    #[test]
    fn mpsc_impl() {
        mpsc(StaticQueue::<_, 2>::new);
    }

    #[test]
    fn submit_impl() {
        submit(StaticQueue::<_, 2>::new);
    }

    #[test]
    fn visible_impl() {
        visible(StaticQueue::<_, 4>::new);
    }
}

#[cfg(feature = "nblf-queue")]
mod pooled {
    use nblf_queue::PooledStaticQueue;

    use super::*;

    #[test]
    fn submit_impl() {
        submit(PooledStaticQueue::<_, 2>::new);
    }
}
