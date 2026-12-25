#[cfg(not(any(loom, shuttle)))]
pub(super) use core_::*;
#[cfg(loom)]
pub(super) use loom::{
    cell,
    hint,
    sync::{Mutex, atomic},
};
#[cfg(shuttle)]
pub(super) use shuttle_::*;

#[cfg(not(any(loom, shuttle)))]
mod core_ {
    pub(crate) use core::{hint, sync::atomic};
    pub(crate) use std::{sync::Mutex, thread};
}

#[cfg(shuttle)]
mod shuttle_ {
    pub(crate) use shuttle::{
        hint,
        sync::{Mutex, atomic},
        thread,
    };
}

/// `core`'s cell with loom's interface.
#[cfg(not(loom))]
pub(super) mod cell {
    pub(crate) struct UnsafeCell<T>(core::cell::UnsafeCell<T>);

    impl<T> UnsafeCell<T> {
        pub(crate) fn new(data: T) -> Self {
            Self(core::cell::UnsafeCell::new(data))
        }

        pub(crate) fn with_mut<R>(&self, f: impl FnOnce(*mut T) -> R) -> R {
            f(self.0.get())
        }
    }
}
