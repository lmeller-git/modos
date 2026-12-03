//! Splits the selected tests into boots.

use core::{num::NonZeroU16, ops::Range};

use test_types::Flags;

use crate::elf::Test;

/// Tests run in one boot: `test.run=<start>..<end>`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Batch {
    pub(crate) range: Range<usize>,
    /// QEMU's `-smp`; tests only share a boot with the same count.
    pub(crate) cpus: u16,
}

impl Batch {
    /// The tests from `next` on, which a fresh boot runs once the kernel stopped before them.
    pub(crate) fn rest(&self, next: usize) -> Option<Self> {
        let range = next..self.range.end;
        (!range.is_empty()).then_some(Self {
            range,
            cpus: self.cpus,
        })
    }
}

/// Contiguous runs of selected tests with one cpu count, cut at `CLEAN_BEFORE`/`CLEAN_AFTER`.
pub(crate) fn batches(tests: &[Test], selected: &[bool], default_cpus: u16) -> Vec<Batch> {
    let mut out: Vec<Batch> = Vec::new();
    // Whether the next selected test may join the last batch.
    let mut open = false;
    for (index, (test, &selected)) in tests.iter().zip(selected).enumerate() {
        if !selected {
            open = false;
            continue;
        }
        let cpus = test.config.cpus().map_or(default_cpus, NonZeroU16::get);
        match out.last_mut() {
            Some(last)
                if open
                    && !test.config.flags.contains(Flags::CLEAN_BEFORE)
                    && last.cpus == cpus =>
            {
                last.range.end = index + 1;
            }
            _ => out.push(Batch {
                range: index..index + 1,
                cpus,
            }),
        }
        open = !test.config.flags.contains(Flags::CLEAN_AFTER);
    }
    out
}

#[cfg(test)]
mod tests {
    use core::num::NonZeroU16;

    use proptest::prelude::*;
    use test_host::config;
    use test_types::TestConfig;

    use super::*;

    const DEFAULT_CPUS: u16 = 4;

    fn test() -> impl Strategy<Value = Test> {
        let flags = any::<u8>().prop_map(Flags::from_bits_truncate);
        (flags, proptest::option::of(1u16..=2)).prop_map(|(flags, cpus)| {
            let mut config = TestConfig::new().with_flags(flags);
            if let Some(cpus) = cpus.and_then(NonZeroU16::new) {
                config = config.with_cpus(cpus);
            }
            Test {
                name: String::new(),
                config,
            }
        })
    }

    fn cpus(test: &Test) -> u16 {
        test.config.cpus().map_or(DEFAULT_CPUS, NonZeroU16::get)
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
                        prop_assert_eq!(cpus(&tests[i]), batch.cpus);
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
                        && a.cpus == b.cpus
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
            let batch = Batch {
                range: 2..5,
                cpus: DEFAULT_CPUS,
            };
            assert_eq!(
                batch.rest(3),
                Some(Batch {
                    range: 3..5,
                    cpus: DEFAULT_CPUS
                })
            );
            assert_eq!(batch.rest(4).map(|b| b.range), Some(4..5));
            assert_eq!(batch.rest(5), None);
        }
    }
}
