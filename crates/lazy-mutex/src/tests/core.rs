use super::{
    test_library::{bounded, deferred, full, mpsc, owned, visible},
    utils::LockedDeque,
};

#[test]
fn bounded_impl() {
    bounded();
}

#[test]
fn deferred_impl() {
    deferred(LockedDeque::new(2));
}

#[test]
fn full_impl() {
    full(LockedDeque::new(3), 3);
}

#[test]
fn owned_impl() {
    owned(LockedDeque::new(2));
}

#[test]
fn mpsc_impl() {
    mpsc(LockedDeque::new(3));
}

#[test]
fn visible_impl() {
    visible(LockedDeque::new(3));
    // Rarely full, so that producers overlap.
    visible(LockedDeque::new(64));
}
