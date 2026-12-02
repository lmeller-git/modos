//! Turns the serial output of one boot into test results.

use test_types::report::Event;

use crate::plan::Batch;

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
pub(crate) struct Session {
    batch: Batch,
    next: usize,
    running: Option<(usize, Vec<String>)>,
    results: Vec<TestResult>,
    boot_output: Vec<String>,
    done: bool,
    error: Option<String>,
}

impl Session {
    pub(crate) fn new(batch: Batch) -> Self {
        Self {
            next: batch.range.start,
            batch,
            running: None,
            results: Vec::new(),
            boot_output: Vec::new(),
            done: false,
            error: None,
        }
    }

    /// The test now running, for its timeout.
    pub(crate) fn running(&self) -> Option<usize> {
        self.running.as_ref().map(|(index, _)| *index)
    }

    /// Whether the boot cannot produce more results; the caller may stop QEMU.
    pub(crate) fn finished(&self) -> bool {
        self.done || self.error.is_some()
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
            (Event::Start(index), None)
                if index == self.next && self.batch.range.contains(&index) =>
            {
                self.running = Some((index, Vec::new()));
            }
            (Event::Pass(index), Some((running, output))) if index == running => {
                self.finish(index, Outcome::Pass, output);
            }
            (Event::Fail(index), Some((running, output))) if index == running => {
                self.finish(index, Outcome::Fail, output);
            }
            (Event::Done, None) if self.next == self.batch.range.end => self.done = true,
            (Event::Abort, None) => self.error = Some("the kernel test runner aborted".into()),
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
        if let Some((index, output)) = self.running.take().filter(|_| self.error.is_none()) {
            let outcome = match end {
                End::TimedOut => Outcome::TimedOut,
                End::Exited(code) => Outcome::Crashed(code),
            };
            self.finish(index, outcome, output);
        }
        let reached = self.next > self.batch.range.start;
        let rest = match (self.done || self.error.is_some(), reached) {
            (false, true) => self.batch.after(self.next - 1),
            _ => None,
        };
        if !self.finished() && !reached {
            self.error = Some(match end {
                End::TimedOut => "timed out before the first test started".into(),
                End::Exited(code) => {
                    format!("QEMU exited ({code:?}) before the first test started")
                }
            });
        }
        Report {
            results: self.results,
            rest,
            error: self.error,
            boot_output: self.boot_output,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plan::Machine;

    const MACHINE: Machine = Machine { cpus: 1 };

    fn run(range: core::ops::Range<usize>, lines: &[&str], end: End) -> Report {
        let mut session = Session::new(Batch {
            range,
            machine: MACHINE,
        });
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

    fn rest(report: &Report) -> Option<core::ops::Range<usize>> {
        report.rest.as_ref().map(|batch| batch.range.clone())
    }

    mod session {
        use super::*;

        #[test]
        fn complete() {
            let report = run(
                2..4,
                &[
                    "boot",
                    "@@ktest start 2",
                    "out",
                    "@@ktest pass 2",
                    "@@ktest start 3",
                    "@@ktest fail 3",
                    "@@ktest done",
                ],
                End::Exited(Some(35)),
            );
            assert_eq!(outcomes(&report), [(2, Outcome::Pass), (3, Outcome::Fail)]);
            assert_eq!(report.results[0].output, ["out"]);
            assert_eq!(report.boot_output, ["boot"]);
            assert_eq!((rest(&report), report.error), (None, None));
        }

        #[test]
        fn stops_early() {
            // A panic verdict ends the boot; the rest needs a fresh one.
            let verdict = run(
                0..3,
                &["@@ktest start 0", "@@ktest fail 0"],
                End::Exited(Some(35)),
            );
            assert_eq!(outcomes(&verdict), [(0, Outcome::Fail)]);
            assert_eq!(rest(&verdict), Some(1..3));

            let hang = run(
                0..3,
                &["@@ktest start 0", "@@ktest pass 0", "@@ktest start 1"],
                End::TimedOut,
            );
            assert_eq!(
                outcomes(&hang),
                [(0, Outcome::Pass), (1, Outcome::TimedOut)]
            );
            assert_eq!(rest(&hang), Some(2..3));

            let crash = run(0..2, &["@@ktest start 0"], End::Exited(None));
            assert_eq!(outcomes(&crash), [(0, Outcome::Crashed(None))]);
            assert_eq!(rest(&crash), Some(1..2));
            assert!(
                [verdict.error, hang.error, crash.error]
                    .iter()
                    .all(Option::is_none)
            );
        }

        #[test]
        fn boot_failure() {
            for end in [End::TimedOut, End::Exited(Some(35))] {
                let report = run(0..2, &["Panic: early"], end);
                assert!(report.results.is_empty());
                assert_eq!(rest(&report), None);
                assert!(report.error.is_some(), "{end:?}");
            }
        }

        #[test]
        fn protocol_errors() {
            let cases: [&[&str]; 6] = [
                &["@@ktest start 1"],                                   // skipped test 0
                &["@@ktest start 0", "@@ktest start 1"],                // no verdict
                &["@@ktest pass 0"],                                    // verdict without start
                &["@@ktest start 0", "@@ktest pass 1"],                 // verdict for another test
                &["@@ktest start 0", "@@ktest pass 0", "@@ktest done"], // done too early
                &["@@ktest abort"],
            ];
            for lines in cases {
                let report = run(0..2, lines, End::Exited(Some(33)));
                assert!(report.error.is_some(), "{lines:?}");
                assert!(report.results.is_empty(), "{lines:?}");
                assert_eq!(rest(&report), None, "{lines:?}");
            }
        }
    }
}
