use nblf_queue::{MPMCQueue, PooledDynamicQueue, PooledStaticQueue, Resize, StaticQueue};

use super::{
    test_library::{deferred, full, mpsc, owned, visible},
    utils::{Item, Seen, Spinlock, THREADS, item, lazy},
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

mod pooled {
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

    #[cfg(feature = "alloc")]
    #[test]
    fn with_capacity() {
        use crate::PooledLazyMutex;

        let m = PooledLazyMutex::<Spinlock, Seen, Item>::with_capacity([0; THREADS], 2);
        m.defer(item(0, 0)).unwrap();
        m.defer(item(0, 1)).unwrap();
        assert_eq!(m.defer(item(0, 2)), Err(item(0, 2)));
        assert_eq!(*m.lock(), [2, 0]);
    }
}

mod len_bound {
    use super::*;

    /// `MPMCQueue::len` may miss completed pushes.
    struct Stale(StaticQueue<Item, 3>);

    impl MPMCQueue for Stale {
        type Item = Item;

        fn push(&self, item: Item) -> Result<(), Item> {
            self.0.push(item)
        }

        fn pop(&self) -> Option<Item> {
            self.0.pop()
        }

        fn len(&self) -> usize {
            0
        }

        fn capacity(&self) -> usize {
            self.0.capacity()
        }
    }

    #[test]
    fn stale_len() {
        full(Stale(StaticQueue::new()), 3);
    }

    /// Items left over from before a shrink exceed the capacity.
    #[test]
    fn shrunk() {
        let m = lazy(PooledDynamicQueue::<Item>::new(8));
        for i in 0..8 {
            m.defer(item(0, i)).unwrap();
        }
        assert!(m.queue().resize(2));
        assert_eq!(*m.lock(), [8, 0]);
    }
}
