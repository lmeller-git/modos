use super::{
    test_library::{mpsc, visible},
    utils::LockedDeque,
};

mod locked_deque {
    use super::*;

    #[test]
    fn mpsc_impl() {
        shuttle::check_pct(|| mpsc(LockedDeque::new(3)), 100, 4);
    }

    #[test]
    fn visible_impl() {
        shuttle::check_pct(|| visible(LockedDeque::new(3)), 100, 4);
    }
}

#[cfg(feature = "nblf-queue")]
mod static_queue {
    use nblf_queue::StaticQueue;

    use super::*;

    #[test]
    fn mpsc_impl() {
        shuttle::check_pct(|| mpsc(StaticQueue::<_, 3>::new()), 100, 4);
    }

    #[test]
    fn visible_impl() {
        shuttle::check_pct(|| visible(StaticQueue::<_, 3>::new()), 100, 4);
    }
}

#[cfg(feature = "nblf-queue")]
mod pooled {
    use nblf_queue::PooledStaticQueue;

    use super::*;

    #[test]
    fn mpsc_impl() {
        shuttle::check_pct(|| mpsc(PooledStaticQueue::<_, 3>::new()), 100, 4);
    }

    #[test]
    fn visible_impl() {
        shuttle::check_pct(|| visible(PooledStaticQueue::<_, 3>::new()), 100, 4);
    }
}
