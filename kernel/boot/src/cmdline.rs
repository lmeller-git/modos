//! Kernel command line handed over by the bootloader.

use alloc::boxed::Box;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cmdline<'a>(&'a str);

/// `key` or `key=value` split at the first `=`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Arg<'a> {
    pub key: &'a str,
    pub value: Option<&'a str>,
}

impl<'a> Cmdline<'a> {
    pub const fn new(raw: &'a str) -> Self {
        Self(raw)
    }

    pub const fn as_str(&self) -> &'a str {
        self.0
    }

    pub fn args(&self) -> impl Iterator<Item = Arg<'a>> + use<'a> {
        self.0
            .split_ascii_whitespace()
            .map(|token| match token.split_once('=') {
                Some((key, value)) => Arg {
                    key,
                    value: Some(value),
                },
                None => Arg {
                    key: token,
                    value: None,
                },
            })
    }

    /// Value of the last `key=value`
    pub fn value(&self, key: &str) -> Option<&'a str> {
        self.args()
            .filter(|arg| arg.key == key)
            .filter_map(|arg| arg.value)
            .last()
    }

    /// Whether `key` appears as a bare flag, without any `value`.
    pub fn flag(&self, key: &str) -> bool {
        self.args().any(|arg| arg.key == key && arg.value.is_none())
    }

    pub fn leak(self) -> Cmdline<'static> {
        Cmdline(Box::leak(Box::from(self.0)))
    }
}

#[cfg(test)]
mod tests {
    use alloc::{string::String, vec::Vec};

    use proptest::prelude::*;
    use test_host::config;

    use super::*;

    /// Mostly from a tiny set, so duplicate keys are common.
    fn key() -> impl Strategy<Value = String> {
        prop_oneof![3 => "[a-c]", 1 => "[a-z][a-z0-9._-]{0,4}"]
    }

    fn arg() -> impl Strategy<Value = (String, Option<String>)> {
        (key(), proptest::option::of("[a-z0-9=,._-]{0,6}"))
    }

    fn separator() -> impl Strategy<Value = String> {
        "[ \t\n]{1,3}"
    }

    fn render(args: &[(String, Option<String>)], seps: &[String]) -> String {
        let mut out = seps[0].clone();
        for ((key, value), sep) in args.iter().zip(&seps[1..]) {
            out.push_str(key);
            if let Some(value) = value {
                out.push('=');
                out.push_str(value);
            }
            out.push_str(sep);
        }
        out
    }

    fn cmdline() -> impl Strategy<Value = (Vec<(String, Option<String>)>, String)> {
        proptest::collection::vec(arg(), 0..8).prop_flat_map(|args| {
            let n = args.len() + 1;
            proptest::collection::vec(separator(), n)
                .prop_map(move |seps| (args.clone(), render(&args, &seps)))
        })
    }

    proptest! {
        #![proptest_config(config())]

        #[test]
        fn args((expected, raw) in cmdline()) {
            let parsed: Vec<_> = Cmdline::new(&raw).args().collect();
            let expected: Vec<_> = expected
                .iter()
                .map(|(key, value)| Arg { key, value: value.as_deref() })
                .collect();
            prop_assert_eq!(parsed, expected);
        }

        #[test]
        fn lookup((args, raw) in cmdline(), probe in key()) {
            let cmdline = Cmdline::new(&raw);
            let matching = || args.iter().filter(|(key, _)| *key == probe);
            let value = matching().filter_map(|(_, value)| value.as_deref()).next_back();
            prop_assert_eq!(cmdline.value(&probe), value);
            prop_assert_eq!(cmdline.flag(&probe), matching().any(|(_, value)| value.is_none()));
        }
    }
}
