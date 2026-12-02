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
    hint::black_box,
    ops::Range,
    sync::atomic::{AtomicUsize, Ordering},
};

use boot::cmdline::Cmdline;
use early_log::early_println;
use test_types::{Flags, Header, RUN_KEY, TestDescriptor, report::Event};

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
    /// Without [`RUN_KEY`], runs the whole table.
    pub fn from_cmdline(cmdline: Option<Cmdline<'_>>) -> Result<Self, PlanError> {
        let len = table().len();
        let range = match cmdline.and_then(|cmdline| cmdline.value(RUN_KEY)) {
            Some(value) => parse_range(value, len)?,
            None => 0..len,
        };
        Ok(Self { range })
    }

    /// Runs the planned tests in order. Returns whether all passed.
    pub fn run(&self) -> bool {
        let tests = table();
        let mut passed = true;

        for index in self.range.clone() {
            let test = &tests[index];

            CURRENT.store(index, Ordering::SeqCst);
            early_println!("{}", Event::Start(index));
            test.run();
            CURRENT.store(IDLE, Ordering::SeqCst);

            if test.config().flags.contains(Flags::SHOULD_PANIC) {
                early_println!("{} did not panic", test.name());
                early_println!("{}", Event::Fail(index));
                passed = false;
            } else {
                early_println!("{}", Event::Pass(index));
            }
        }

        early_println!("{}", Event::Done);
        passed
    }
}

/// Reports why no test can run.
pub fn abort(reason: impl fmt::Display) {
    early_println!("test runner: {reason}");
    early_println!("{}", Event::Abort);
}

/// Reports a panic as the running tests result. `None` if no test was running.
pub fn on_panic() -> Option<bool> {
    let index = CURRENT.swap(IDLE, Ordering::SeqCst);
    if index == IDLE {
        return None;
    }

    let passed = table()[index].config().flags.contains(Flags::SHOULD_PANIC);
    let event = if passed {
        Event::Pass(index)
    } else {
        Event::Fail(index)
    };

    early_println!("{event}");
    Some(passed)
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
    let start = &raw const __kernel_tests_start;
    // Distinct statics are assumed to differ in address, so hide one side from the optimiser.
    assert!(
        black_box(start.addr()) == (&raw const HEADER).addr(),
        "the test header does not sit at the start of .kernel_tests"
    );

    let first = start
        .wrapping_add(size_of::<Header>())
        .cast::<TestDescriptor>();
    let bytes = (&raw const __kernel_tests_end).addr() - first.addr();
    assert!(bytes.is_multiple_of(size_of::<TestDescriptor>()));

    // SAFETY: the linker script puts `HEADER` (checked above) and then only the
    // `.kernel_tests.entries` statics, each a `TestDescriptor`, between the two symbols. They
    // are contiguous because the header and descriptor sizes are multiples of the descriptor
    // alignment, and they are immutable statics, so valid for `'static`.
    unsafe { core::slice::from_raw_parts(first, bytes / size_of::<TestDescriptor>()) }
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
