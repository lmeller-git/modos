//! Layout of the kernel test table and the serial report protocol.
//!
//! Shared by the in-kernel runner and the host harness, which decodes it from the kernel ELF ([`table`]).

#![no_std]
#![expect(clippy::empty_enums, reason = "zerocopy derives expand to empty enums")]

#[cfg(test)]
extern crate alloc;
#[cfg(test)]
extern crate std;

use core::{
    fmt,
    num::{NonZeroU16, NonZeroU32},
};

#[cfg(feature = "macros")]
pub use test_gen::kernel_test;
use zerocopy::{
    FromBytes,
    Immutable,
    IntoBytes,
    KnownLayout,
    Unaligned,
    little_endian::{U16, U32},
};

pub mod report;
pub mod table;

/// Kernel cmd line key for run option
pub const RUN_KEY: &str = "test.run";

/// linker section for test data
pub const SECTION: &str = ".kernel_tests";

pub const MAGIC: [u8; 8] = *b"MODOSTST";
pub const VERSION: u32 = 2;

/// First entry of the test section; lets the harness reject a table it cannot read.
///
/// unaligned, little endian.
#[repr(C)]
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, FromBytes, IntoBytes, Immutable, KnownLayout, Unaligned,
)]
pub struct Header {
    pub magic: [u8; 8],
    pub version: U32,
    pub descriptor_size: U32,
}

impl Header {
    pub const CURRENT: Self = Self {
        magic: MAGIC,
        version: U32::new(VERSION),
        #[expect(clippy::cast_possible_truncation, reason = "asserted below")]
        descriptor_size: U32::new(size_of::<TestDescriptor>() as u32),
    };
}

/// A `&'static str` with a fixed `#[repr(C)]` layout.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct RawStr {
    ptr: *const u8,
    len: usize,
}

// SAFETY: only built from `&'static str`, which is `Sync` and `Send`.
unsafe impl Sync for RawStr {}
// SAFETY: see `Sync`.
unsafe impl Send for RawStr {}

impl RawStr {
    pub const fn new(s: &'static str) -> Self {
        Self {
            ptr: s.as_ptr(),
            len: s.len(),
        }
    }

    pub const fn as_str(&self) -> &'static str {
        // SAFETY: `new` is the only constructor and took these from a `&'static str`.
        unsafe { core::str::from_utf8_unchecked(core::slice::from_raw_parts(self.ptr, self.len)) }
    }
}

/// Separates the extra QEMU arguments of a test in its encoded [`TestDescriptor`] string.
pub const QEMU_ARG_SEPARATOR: char = '\0';

/// The arguments of an encoded `qemu_args` string: joined by [`QEMU_ARG_SEPARATOR`], none if empty.
pub fn qemu_args(encoded: &str) -> impl Iterator<Item = &str> {
    (!encoded.is_empty())
        .then(|| encoded.split(QEMU_ARG_SEPARATOR))
        .into_iter()
        .flatten()
}

/// Test options that are switches.
#[repr(transparent)]
#[derive(
    Clone, Copy, PartialEq, Eq, Hash, FromBytes, IntoBytes, Immutable, KnownLayout, Unaligned,
)]
pub struct Flags(u8);

bitflags::bitflags! {
    impl Flags: u8 {
        /// Boot a clean kernel for this test.
        const CLEAN_BEFORE = 1 << 0;
        /// Boot a clean kernel after this test.
        const CLEAN_AFTER = 1 << 1;
        /// The test passes iff it panics.
        const SHOULD_PANIC = 1 << 2;
        /// The harness does not schedule it.
        const IGNORE = 1 << 3;
    }
}

impl fmt::Debug for Flags {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        bitflags::parser::to_writer(self, f)
    }
}

/// Config of a single test. Zero is the harness default.
#[repr(C)]
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, FromBytes, IntoBytes, Immutable, KnownLayout, Unaligned,
)]
pub struct TestConfig {
    timeout_ms: U32,
    cpus: U16,
    pub flags: Flags,
}

impl Default for TestConfig {
    fn default() -> Self {
        Self::new()
    }
}

impl TestConfig {
    pub const fn new() -> Self {
        Self {
            timeout_ms: U32::ZERO,
            cpus: U16::ZERO,
            flags: Flags::empty(),
        }
    }

    /// Overrides the default per-test timeout.
    pub const fn timeout_ms(&self) -> Option<NonZeroU32> {
        NonZeroU32::new(self.timeout_ms.get())
    }

    /// Overrides the default cpu count.
    pub const fn cpus(&self) -> Option<NonZeroU16> {
        NonZeroU16::new(self.cpus.get())
    }

    pub const fn with_timeout_ms(mut self, ms: NonZeroU32) -> Self {
        self.timeout_ms = U32::new(ms.get());
        self
    }

    pub const fn with_cpus(mut self, cpus: NonZeroU16) -> Self {
        self.cpus = U16::new(cpus.get());
        self
    }

    /// Adds `flags` to the current ones.
    pub const fn with_flags(mut self, flags: Flags) -> Self {
        self.flags = self.flags.union(flags);
        self
    }
}

/// A test as emitted by `#[kernel_test]` into `.kernel_tests`.
#[repr(C)]
pub struct TestDescriptor {
    name: RawStr,
    /// Extra QEMU arguments, encoded for [`qemu_args`].
    qemu_args: RawStr,
    config: TestConfig,
    entry: fn(),
}

impl TestDescriptor {
    pub const fn new(
        name: &'static str,
        qemu_args: &'static str,
        config: TestConfig,
        entry: fn(),
    ) -> Self {
        Self {
            name: RawStr::new(name),
            qemu_args: RawStr::new(qemu_args),
            config,
            entry,
        }
    }

    pub const fn name(&self) -> &'static str {
        self.name.as_str()
    }

    /// Extra QEMU arguments the harness boots this test with, after its defaults.
    pub fn qemu_args(&self) -> impl Iterator<Item = &'static str> {
        qemu_args(self.qemu_args.as_str())
    }

    pub const fn config(&self) -> &TestConfig {
        &self.config
    }

    pub fn run(&self) {
        (self.entry)();
    }
}

// The kernel's layout, which `table::RawDescriptor` mirrors.
#[cfg(target_pointer_width = "64")]
const _: () = {
    assert!(size_of::<Header>() == 16);
    assert!(size_of::<TestConfig>() == 7);
    assert!(size_of::<TestDescriptor>() == 48);
    // Descriptors follow the header without a gap.
    assert!(size_of::<Header>().is_multiple_of(align_of::<TestDescriptor>()));
};

#[cfg(test)]
mod tests {
    mod qemu_args {
        use alloc::{string::String, vec::Vec};

        use proptest::prelude::*;
        use test_host::config;

        use crate::{QEMU_ARG_SEPARATOR, qemu_args};

        proptest! {
            #![proptest_config(config())]

            /// Decodes what `#[kernel_test(qemu_args = [..])]` encodes: non-empty args without
            /// the separator, joined by it.
            #[test]
            fn decode(args in proptest::collection::vec("[^\\x00]{1,8}", 0..5)) {
                let encoded = args.join(&String::from(QEMU_ARG_SEPARATOR));
                prop_assert_eq!(qemu_args(&encoded).collect::<Vec<_>>(), args);
            }
        }
    }
}
