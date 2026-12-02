//! Serial line protocol from the kernel runner to the harness.
//!
//! One event per line.

use core::fmt;

const PREFIX: &str = "@@ktest ";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    Start(usize),
    Pass(usize),
    Fail(usize),
}

impl fmt::Display for Event {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Start(i) => write!(f, "{PREFIX}start {i}"),
            Self::Pass(i) => write!(f, "{PREFIX}pass {i}"),
            Self::Fail(i) => write!(f, "{PREFIX}fail {i}"),
        }
    }
}

impl Event {
    /// Finds an event anywhere in `line`; firmware escape codes may precede it.
    pub fn parse(line: &str) -> Option<Self> {
        let (_, rest) = line.split_once(PREFIX)?;
        let mut words = rest.split_ascii_whitespace();
        let (kind, index) = (words.next()?, words.next()?.parse().ok()?);
        if words.next().is_some() {
            return None;
        }
        match kind {
            "start" => Some(Self::Start(index)),
            "pass" => Some(Self::Pass(index)),
            "fail" => Some(Self::Fail(index)),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use alloc::format;

    use proptest::prelude::*;
    use test_host::config;

    use super::*;

    fn event() -> impl Strategy<Value = Event> {
        prop_oneof![
            any::<usize>().prop_map(Event::Start),
            any::<usize>().prop_map(Event::Pass),
            any::<usize>().prop_map(Event::Fail),
        ]
    }

    mod event {
        use super::*;

        proptest! {
            #![proptest_config(config())]

            #[test]
            fn roundtrip(event in event(), noise in "[^@]{0,8}") {
                prop_assert_eq!(Event::parse(&format!("{noise}{event}")), Some(event));
            }

            #[test]
            fn trailing_garbage(event in event(), extra in "[a-z0-9]{1,4}") {
                prop_assert_eq!(Event::parse(&format!("{event} {extra}")), None);
            }
        }

        #[test]
        fn plain_output() {
            for line in [
                "",
                "Panic: at foo",
                "@@ktest",
                "@@ktest start",
                "@@ktest start x",
                "@@ktest done",
                "@@ktest done 1",
            ] {
                assert_eq!(Event::parse(line), None, "{line}");
            }
        }
    }
}
