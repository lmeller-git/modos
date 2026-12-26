use nblf_queue::StaticQueue;

use super::{
    test_library::{deferred, full, mpsc, owned, visible},
    utils::{Item, Seen, Spinlock, THREADS, item},
};
use crate::StaticLazyMutex;

mod static_queue {
    use super::*;

    #[test]
    fn in_static() {
        static MUTEX: StaticLazyMutex<Spinlock, Seen, Item, 2> =
            StaticLazyMutex::const_new([0; THREADS]);

        MUTEX.defer(item(1, 0)).unwrap();
        assert_eq!(*MUTEX.lock(), [0, 1]);
    }

    #[test]
    fn deferred_impl() {
        deferred(StaticQueue::<_, 2>::new());
    }

    #[test]
    fn full_impl() {
        full(StaticQueue::<_, 3>::new(), 3);
    }

    #[test]
    fn owned_impl() {
        owned(StaticQueue::<_, 2>::new());
    }

    #[test]
    fn mpsc_impl() {
        mpsc(StaticQueue::<_, 3>::new());
    }

    #[test]
    fn visible_impl() {
        visible(StaticQueue::<_, 3>::new());
        // Rarely full, so that producers overlap.
        visible(StaticQueue::<_, 64>::new());
    }
}

#[cfg(feature = "alloc")]
mod pooled {
    use nblf_queue::PooledQueue;

    use super::*;
    use crate::PooledLazyMutex;

    #[test]
    fn full_impl() {
        full(PooledQueue::new(3), 3);
    }

    #[test]
    fn mpsc_impl() {
        mpsc(PooledQueue::new(3));
    }

    #[test]
    fn visible_impl() {
        visible(PooledQueue::new(64));
    }

    #[test]
    fn with_capacity() {
        let m = PooledLazyMutex::<Spinlock, Seen, Item>::with_capacity([0; THREADS], 2);
        m.defer(item(0, 0)).unwrap();
        m.defer(item(0, 1)).unwrap();
        assert_eq!(m.defer(item(0, 2)), Err(item(0, 2)));
        assert_eq!(*m.lock(), [2, 0]);
    }
}

#[cfg(feature = "pool")]
mod pooled_static {
    use nblf_queue::PooledStaticQueue;

    use super::*;

    #[test]
    fn full_impl() {
        full(PooledStaticQueue::<_, 3>::new(), 3);
    }

    #[test]
    fn mpsc_impl() {
        mpsc(PooledStaticQueue::<_, 3>::new());
    }

    #[test]
    fn visible_impl() {
        visible(PooledStaticQueue::<_, 64>::new());
    }
}
