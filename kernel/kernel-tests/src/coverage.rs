//! Coverage counters, written once as a profraw for the harness to collect for `cargo llvm-cov`.

use core::sync::atomic::{AtomicBool, Ordering};

use minicov::{CoverageWriteError, CoverageWriter};

struct Sink(fn(&[u8]));

impl CoverageWriter for Sink {
    fn write(&mut self, data: &[u8]) -> Result<(), CoverageWriteError> {
        (self.0)(data);
        Ok(())
    }
}

/// Writes the counters through `write` on the first call only, so a fault while dumping
/// cannot recurse.
pub fn dump(write: fn(&[u8])) {
    static DUMPED: AtomicBool = AtomicBool::new(false);
    if DUMPED.swap(true, Ordering::SeqCst) {
        return;
    }
    // SAFETY: `DUMPED` admits a single caller, so the capture never runs concurrently.
    unsafe { minicov::capture_coverage(&mut Sink(write)) }.expect("`Sink` never fails");
}
