//! In-kernel test runner
//!
//! Test failure is simply a crash. Communication with harness happens via `early_log`.

#![no_std]

#[cfg(test)]
extern crate alloc;
#[cfg(test)]
extern crate std;

use core::{
    fmt,
    ops::Range,
    sync::atomic::{AtomicUsize, Ordering},
};

use early_log::early_println;
use test_types::{Flags, Header, RUN_KEY, TestDescriptor, report::Event};

#[cfg(all(feature = "coverage", target_os = "none"))]
mod coverage;

/// Writes this boot's coverage counters as one profraw through `write`, e.g. to a debug port.
///
/// Only with feature `coverage` on bare metal.
#[cfg(all(feature = "coverage", target_os = "none"))]
pub use coverage::dump as dump_coverage;

/// Without coverage there is nothing to write.
#[cfg(not(all(feature = "coverage", target_os = "none")))]
pub fn dump_coverage(_write: fn(&[u8])) {}

/// At the beginning of `.kernel_tests`.
#[used]
#[unsafe(link_section = ".kernel_tests.header")]
static HEADER: Header = Header::CURRENT;

// TODO: may want to change this to core_local, if different cores can run different tests in parallel.
/// Index of the running test, for the panic handler on any cpu.
static CURRENT: AtomicUsize = AtomicUsize::new(IDLE);
const IDLE: usize = usize::MAX;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PlanError {
    Syntax,
    OutOfRange { range: Range<usize>, len: usize },
}

impl fmt::Display for PlanError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Syntax => write!(f, "expected `{RUN_KEY}=<start>..<end>`"),
            Self::OutOfRange { range, len } => {
                write!(f, "{RUN_KEY}={range:?} is outside the {len} tests")
            }
        }
    }
}

/// The tests this boot runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plan {
    range: Range<usize>,
}

impl Plan {
    /// `run` is the value of [`RUN_KEY`]. Runs the whole table if `None`.
    pub fn parse(run: Option<&str>) -> Result<Self, PlanError> {
        let len = table().len();
        let range = match run {
            Some(value) => parse_range(value, len)?,
            None => 0..len,
        };
        Ok(Self { range })
    }

    /// Runs the planned tests in order, until one panics.
    pub fn run(&self) {
        let tests = table();
        for index in self.range.clone() {
            let test = &tests[index];

            CURRENT.store(index, Ordering::SeqCst);
            early_println!("{}", Event::Start(index));
            test.run();
            CURRENT.store(IDLE, Ordering::SeqCst);

            if test.config().flags.contains(Flags::SHOULD_PANIC) {
                early_println!("{} did not panic", test.name());
                early_println!("{}", Event::Fail(index));
            } else {
                early_println!("{}", Event::Pass(index));
            }
        }
    }
}

/// Reports a panic as the running test's result, if a test is running.
pub fn on_panic() {
    let index = CURRENT.swap(IDLE, Ordering::SeqCst);
    if index == IDLE {
        return;
    }
    let event = if table()[index].config().flags.contains(Flags::SHOULD_PANIC) {
        Event::Pass(index)
    } else {
        Event::Fail(index)
    };
    early_println!("{event}");
}

fn parse_range(value: &str, len: usize) -> Result<Range<usize>, PlanError> {
    let (start, end) = value.split_once("..").ok_or(PlanError::Syntax)?;
    let start = start.parse().map_err(|_| PlanError::Syntax)?;
    let end = end.parse().map_err(|_| PlanError::Syntax)?;
    let range = start..end;
    if start > end || end > len {
        return Err(PlanError::OutOfRange { range, len });
    }
    Ok(range)
}

fn table() -> &'static [TestDescriptor] {
    unsafe extern "C" {
        static __kernel_tests_start: u8;
        static __kernel_tests_end: u8;
    }
    let start = (&raw const __kernel_tests_start).cast::<TestDescriptor>();
    let bytes = (&raw const __kernel_tests_end).addr() - start.addr();
    assert!(bytes.is_multiple_of(size_of::<TestDescriptor>()));

    // SAFETY: the linker script puts only the `.kernel_tests.entries` statics, each a
    // `TestDescriptor`, between the two symbols. They are contiguous and `start` is aligned
    // because the descriptor size and the header before them are multiples of the descriptor
    // alignment, and they are immutable statics, so valid for `'static`.
    unsafe { core::slice::from_raw_parts(start, bytes / size_of::<TestDescriptor>()) }
}

#[cfg(test)]
mod tests {
    use alloc::format;

    use proptest::prelude::*;
    use test_host::config;

    use super::*;

    mod parse_range {
        use super::*;

        proptest! {
            #![proptest_config(config())]

            #[test]
            fn bounds(start in 0usize..12, end in 0usize..12, len in 0usize..12) {
                let parsed = parse_range(&format!("{start}..{end}"), len);
                if start <= end && end <= len {
                    prop_assert_eq!(parsed, Ok(start..end));
                } else {
                    prop_assert_eq!(parsed, Err(PlanError::OutOfRange { range: start..end, len }));
                }
            }
        }

        #[test]
        fn syntax() {
            for value in [
                "", "3", "..", "1..", "..2", "1...2", "a..2", "1..b", "-1..2", "1..2..3",
            ] {
                assert_eq!(parse_range(value, 10), Err(PlanError::Syntax), "{value}");
            }
        }
    }
}
