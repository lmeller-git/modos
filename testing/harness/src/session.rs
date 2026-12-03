//! Turns the serial output of one boot into test results.

use ktest::{Flags, report::Event};

use crate::{elf::Test, plan::Batch};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Outcome {
    Pass,
    /// The kernel reported the failure (panic, fault, or a `should_panic` test returned).
    Fail,
    TimedOut,
    /// QEMU exited while the test ran, without a verdict.
    Crashed(Option<i32>),
}

/// How the boot ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum End {
    Exited(Option<i32>),
    TimedOut,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TestResult {
    pub(crate) index: usize,
    pub(crate) outcome: Outcome,
    pub(crate) output: Vec<String>,
}

#[derive(Debug)]
pub(crate) struct Report {
    pub(crate) results: Vec<TestResult>,
    /// Tests this boot did not reach; they get a fresh boot.
    pub(crate) rest: Option<Batch>,
    /// The boot itself went wrong; results so far stand, the rest cannot be trusted.
    pub(crate) error: Option<String>,
    /// Output outside any test.
    pub(crate) boot_output: Vec<String>,
}

#[derive(Debug)]
pub(crate) struct Session<'a> {
    tests: &'a [Test],
    batch: Batch,
    next: usize,
    running: Option<(usize, Vec<String>)>,
    /// The last verdict came from a panic, after which the kernel shuts down.
    stopping: bool,
    results: Vec<TestResult>,
    boot_output: Vec<String>,
    error: Option<String>,
}

impl<'a> Session<'a> {
    pub(crate) fn new(tests: &'a [Test], batch: Batch) -> Self {
        Self {
            tests,
            next: batch.range.start,
            batch,
            running: None,
            stopping: false,
            results: Vec::new(),
            boot_output: Vec::new(),
            error: None,
        }
    }

    /// The test now running, for its timeout.
    pub(crate) fn running(&self) -> Option<usize> {
        self.running.as_ref().map(|(index, _)| *index)
    }

    /// Whether the boot cannot produce more results; the caller may stop QEMU.
    pub(crate) fn finished(&self) -> bool {
        self.stopping || self.next == self.batch.range.end || self.error.is_some()
    }

    pub(crate) fn line(&mut self, line: &str) {
        if self.finished() {
            self.boot_output.push(line.to_owned());
            return;
        }
        let Some(event) = Event::parse(line) else {
            match &mut self.running {
                Some((_, output)) => output.push(line.to_owned()),
                None => self.boot_output.push(line.to_owned()),
            }
            return;
        };
        match (event, self.running.take()) {
            (Event::Start(index), None) if index == self.next => {
                self.running = Some((index, Vec::new()));
            }
            (Event::Pass(index) | Event::Fail(index), Some((running, output)))
                if index == running =>
            {
                let passed = matches!(event, Event::Pass(_));
                // Only a panic passes a `should_panic` test or fails any other.
                let should_panic = self.tests[index].config.flags.contains(Flags::SHOULD_PANIC);
                self.stopping = passed == should_panic;
                let outcome = if passed { Outcome::Pass } else { Outcome::Fail };
                self.finish(index, outcome, output);
            }
            (event, running) => {
                self.running = running;
                self.error = Some(format!(
                    "unexpected `{event}` (expected test {})",
                    self.next
                ));
            }
        }
    }

    fn finish(&mut self, index: usize, outcome: Outcome, output: Vec<String>) {
        self.results.push(TestResult {
            index,
            outcome,
            output,
        });
        self.next = index + 1;
    }

    pub(crate) fn end(mut self, end: End) -> Report {
        // After a protocol error the running test's fate is unknown.
        if self.error.is_none() {
            if let Some((index, output)) = self.running.take() {
                let outcome = match end {
                    End::TimedOut => Outcome::TimedOut,
                    End::Exited(code) => Outcome::Crashed(code),
                };
                self.finish(index, outcome, output);
            } else if !self.finished() {
                // Outside a test, the kernel only stops after a panic verdict or the last test.
                self.error = Some(self.stopped_outside_test(end));
            }
        }
        let rest = match self.error {
            None => self.batch.rest(self.next),
            Some(_) => None,
        };
        Report {
            results: self.results,
            rest,
            error: self.error,
            boot_output: self.boot_output,
        }
    }

    fn stopped_outside_test(&self, end: End) -> String {
        let ended = match end {
            End::TimedOut => "timed out".to_owned(),
            End::Exited(code) => format!("QEMU exited ({code:?})"),
        };
        if self.next == self.batch.range.start {
            format!("{ended} before the first test started")
        } else {
            format!("{ended} after {} returned", self.tests[self.next - 1].name)
        }
    }
}

#[cfg(test)]
mod tests {
    use core::ops::Range;

    use ktest::TestConfig;

    use super::*;
    use crate::plan::Machine;

    /// Feeds `lines` to a boot of `range` of four tests; `should_panic` lists the flagged ones.
    fn run(range: Range<usize>, should_panic: &[usize], lines: &[&str], end: End) -> Report {
        let tests: Vec<Test> = (0..4)
            .map(|index| {
                let flags = if should_panic.contains(&index) {
                    Flags::SHOULD_PANIC
                } else {
                    Flags::empty()
                };
                Test {
                    name: format!("t{index}"),
                    config: TestConfig::new().with_flags(flags),
                    qemu_args: Vec::new(),
                }
            })
            .collect();
        let mut session = Session::new(
            &tests,
            Batch {
                range,
                machine: Machine {
                    cpus: 1,
                    qemu_args: Vec::new(),
                },
            },
        );
        for line in lines {
            session.line(line);
        }
        session.end(end)
    }

    fn outcomes(report: &Report) -> Vec<(usize, Outcome)> {
        report
            .results
            .iter()
            .map(|result| (result.index, result.outcome.clone()))
            .collect()
    }

    fn rest(report: &Report) -> Option<Range<usize>> {
        report.rest.as_ref().map(|batch| batch.range.clone())
    }

    mod session {
        use super::*;

        #[test]
        fn complete() {
            // A returned `should_panic` test fails without ending the boot.
            let report = run(
                1..4,
                &[1],
                &[
                    "boot",
                    "@@ktest start 1",
                    "out",
                    "@@ktest fail 1",
                    "@@ktest start 2",
                    "@@ktest pass 2",
                    "@@ktest start 3",
                    "@@ktest fail 3",
                    "Panic: shutting down",
                ],
                End::Exited(Some(35)),
            );
            assert_eq!(
                outcomes(&report),
                [(1, Outcome::Fail), (2, Outcome::Pass), (3, Outcome::Fail)]
            );
            assert_eq!(report.results[0].output, ["out"]);
            assert_eq!(report.boot_output, ["boot", "Panic: shutting down"]);
            assert_eq!((rest(&report), report.error), (None, None));
        }

        #[test]
        fn stops_early() {
            // A panic verdict ends the boot; the rest needs a fresh one.
            for should_panic in [&[][..], &[0]] {
                let verdict = if should_panic.is_empty() {
                    "fail"
                } else {
                    "pass"
                };
                let report = run(
                    0..3,
                    should_panic,
                    &["@@ktest start 0", &format!("@@ktest {verdict} 0")],
                    End::Exited(Some(35)),
                );
                assert_eq!(rest(&report), Some(1..3), "{verdict}");
                assert_eq!(report.error, None, "{verdict}");
            }

            let hang = run(
                0..3,
                &[],
                &["@@ktest start 0", "@@ktest pass 0", "@@ktest start 1"],
                End::TimedOut,
            );
            assert_eq!(
                outcomes(&hang),
                [(0, Outcome::Pass), (1, Outcome::TimedOut)]
            );
            assert_eq!(rest(&hang), Some(2..3));

            let crash = run(0..2, &[], &["@@ktest start 0"], End::Exited(None));
            assert_eq!(outcomes(&crash), [(0, Outcome::Crashed(None))]);
            assert_eq!(rest(&crash), Some(1..2));
            assert!([hang.error, crash.error].iter().all(Option::is_none));
        }

        #[test]
        fn stopped_outside_test() {
            // The kernel stopped where it should have gone on: before the first test, or
            // after a test returned.
            let cases: [(&[usize], &[&str], usize); 3] = [
                (&[], &["Panic: early"], 0),
                (
                    &[],
                    &["@@ktest start 0", "@@ktest pass 0", "Panic: late"],
                    1,
                ),
                (&[0], &["@@ktest start 0", "@@ktest fail 0"], 1),
            ];
            for (should_panic, lines, results) in cases {
                for end in [End::TimedOut, End::Exited(Some(35))] {
                    let report = run(0..2, should_panic, lines, end);
                    assert!(report.error.is_some(), "{lines:?} {end:?}");
                    assert_eq!(report.results.len(), results, "{lines:?}");
                    assert_eq!(rest(&report), None, "{lines:?}");
                }
            }
        }

        #[test]
        fn protocol_errors() {
            let cases: [&[&str]; 4] = [
                &["@@ktest start 1"],                    // skipped test 0
                &["@@ktest start 0", "@@ktest start 1"], // no verdict
                &["@@ktest pass 0"],                     // verdict without start
                &["@@ktest start 0", "@@ktest pass 1"],  // verdict for another test
            ];
            for lines in cases {
                let report = run(0..2, &[], lines, End::Exited(Some(33)));
                assert!(report.error.is_some(), "{lines:?}");
                assert!(report.results.is_empty(), "{lines:?}");
                assert_eq!(rest(&report), None, "{lines:?}");
            }
        }
    }
}
