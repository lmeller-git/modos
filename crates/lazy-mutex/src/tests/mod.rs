#[cfg(not(any(loom, shuttle)))]
mod core;
#[cfg(loom)]
mod loom;
#[cfg(all(feature = "nblf-queue", not(any(loom, shuttle))))]
mod nblf;
#[cfg(shuttle)]
mod shuttle;
mod sync;
// no thread::scope in loom
#[cfg(not(loom))]
mod test_library;
mod utils;
