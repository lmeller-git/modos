//! Splits the selected tests into boots.

use core::{num::NonZeroU16, ops::Range};

use ktest::Flags;

use crate::elf::Test;

/// The QEMU machine a test boots on; tests only share a boot with the same one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Machine {
    /// QEMU's `-smp`.
    pub(crate) cpus: u16,
    /// The test's own QEMU arguments.
    pub(crate) qemu_args: Vec<String>,
}

impl Machine {
    pub(crate) fn of(test: &Test, default_cpus: u16) -> Self {
        Self {
            cpus: test.config.cpus().map_or(default_cpus, NonZeroU16::get),
            qemu_args: test.qemu_args.clone(),
        }
    }
}

/// Tests run in one boot: `test.run=<start>..<end>`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Batch {
    pub(crate) range: Range<usize>,
    pub(crate) machine: Machine,
}

impl Batch {
    /// The tests from `next` on, which a fresh boot runs once the kernel stopped before them.
    pub(crate) fn rest(&self, next: usize) -> Option<Self> {
        let range = next..self.range.end;
        (!range.is_empty()).then(|| Self {
            range,
            machine: self.machine.clone(),
        })
    }
}

/// Contiguous runs of selected tests with one machine, cut at `CLEAN_BEFORE`/`CLEAN_AFTER`.
pub(crate) fn batches(tests: &[Test], selected: &[bool], default_cpus: u16) -> Vec<Batch> {
    let mut out: Vec<Batch> = Vec::new();
    // Whether the next selected test may join the last batch.
    let mut open = false;
    for (index, (test, &selected)) in tests.iter().zip(selected).enumerate() {
        if !selected {
            open = false;
            continue;
        }
        let machine = Machine::of(test, default_cpus);
        match out.last_mut() {
            Some(last)
                if open
                    && !test.config.flags.contains(Flags::CLEAN_BEFORE)
                    && last.machine == machine =>
            {
                last.range.end = index + 1;
            }
            _ => out.push(Batch {
                range: index..index + 1,
                machine,
            }),
        }
        open = !test.config.flags.contains(Flags::CLEAN_AFTER);
    }
    out
}

#[cfg(test)]
mod tests {
    use core::num::NonZeroU16;

    use ktest::TestConfig;
    use proptest::prelude::*;
    use test_host::config;

    use super::*;

    const DEFAULT_CPUS: u16 = 4;

    fn test() -> impl Strategy<Value = Test> {
        let flags = any::<u8>().prop_map(Flags::from_bits_truncate);
        // Few distinct values, so neighbours often share a machine.
        let qemu_args = proptest::sample::select(vec![vec![], vec!["-m", "256M"], vec!["-m"]]);
        (flags, proptest::option::of(1u16..=2), qemu_args).prop_map(|(flags, cpus, qemu_args)| {
            let mut config = TestConfig::new().with_flags(flags);
            if let Some(cpus) = cpus.and_then(NonZeroU16::new) {
                config = config.with_cpus(cpus);
            }
            Test {
                name: String::new(),
                config,
                qemu_args: qemu_args.into_iter().map(String::from).collect(),
            }
        })
    }

    fn machine(test: &Test) -> Machine {
        Machine::of(test, DEFAULT_CPUS)
    }

    mod batches {
        use super::*;

        proptest! {
            #![proptest_config(config())]

            #[test]
            fn invariants(
                (tests, selected) in proptest::collection::vec((test(), any::<bool>()), 0..12)
                    .prop_map(|pairs| pairs.into_iter().unzip::<_, _, Vec<_>, Vec<_>>())
            ) {
                let batches = batches(&tests, &selected, DEFAULT_CPUS);
                // Every selected test runs exactly once, in order.
                let ran: Vec<usize> = batches.iter().flat_map(|batch| batch.range.clone()).collect();
                let wanted: Vec<usize> = (0..tests.len()).filter(|&i| selected[i]).collect();
                prop_assert_eq!(ran, wanted);
                for batch in &batches {
                    for i in batch.range.clone() {
                        prop_assert_eq!(&machine(&tests[i]), &batch.machine);
                        if i > batch.range.start {
                            prop_assert!(!tests[i].config.flags.contains(Flags::CLEAN_BEFORE));
                            prop_assert!(!tests[i - 1].config.flags.contains(Flags::CLEAN_AFTER));
                        }
                    }
                }
                // Batches are maximal: neighbours could not have been merged.
                for pair in batches.windows(2) {
                    let (a, b) = (&pair[0], &pair[1]);
                    let mergeable = a.range.end == b.range.start
                        && a.machine == b.machine
                        && !tests[b.range.start].config.flags.contains(Flags::CLEAN_BEFORE)
                        && !tests[a.range.end - 1].config.flags.contains(Flags::CLEAN_AFTER);
                    prop_assert!(!mergeable, "{:?} and {:?} could share a boot", a, b);
                }
            }
        }
    }

    mod batch {
        use super::*;

        #[test]
        fn rest() {
            let machine = Machine {
                cpus: DEFAULT_CPUS,
                qemu_args: vec!["-m".into(), "256M".into()],
            };
            let batch = Batch {
                range: 2..5,
                machine: machine.clone(),
            };
            assert_eq!(
                batch.rest(3),
                Some(Batch {
                    range: 3..5,
                    machine
                })
            );
            assert_eq!(batch.rest(4).map(|b| b.range), Some(4..5));
            assert_eq!(batch.rest(5), None);
        }
    }
}
