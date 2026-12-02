//! Decodes the test table from raw section bytes for the host harness.

use core::fmt;

use zerocopy::{FromBytes, Immutable, IntoBytes, KnownLayout, Unaligned, little_endian::U64};

use crate::{Flags, Header, TestConfig};

/// [`crate::TestDescriptor`] as the kernel lays it out, with pointers as plain addresses.
#[repr(C)]
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, FromBytes, IntoBytes, Immutable, KnownLayout, Unaligned,
)]
pub struct RawDescriptor {
    name_addr: U64,
    name_len: U64,
    pub config: TestConfig,
    // The kernel aligns `entry` to 8 and an unaligned type gets no implicit padding.
    _padding: u8,
    entry_addr: U64,
}

const STRIDE: usize = size_of::<RawDescriptor>();

// Pins the mirror to the kernel's layout. The (64-bit) kernel build checks it.
#[cfg(target_pointer_width = "64")]
const _: () = {
    use core::mem::offset_of;

    use crate::{RawStr, TestDescriptor};

    let name = offset_of!(TestDescriptor, name);
    assert!(STRIDE == size_of::<TestDescriptor>());
    assert!(offset_of!(RawDescriptor, name_addr) == name + offset_of!(RawStr, ptr));
    assert!(offset_of!(RawDescriptor, name_len) == name + offset_of!(RawStr, len));
    assert!(offset_of!(RawDescriptor, config) == offset_of!(TestDescriptor, config));
    assert!(offset_of!(RawDescriptor, entry_addr) == offset_of!(TestDescriptor, entry));
};

impl RawDescriptor {
    /// Virtual address of the name in the kernel image.
    pub fn name_addr(&self) -> u64 {
        self.name_addr.get()
    }

    pub fn name_len(&self) -> u64 {
        self.name_len.get()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TableError {
    /// Shorter than a header, or not a whole number of descriptors after it.
    Length(usize),
    Magic([u8; 8]),
    Version(u32),
    DescriptorSize(u32),
}

impl fmt::Display for TableError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Length(len) => write!(f, "test section has invalid length {len}"),
            Self::Magic(magic) => write!(f, "test section has bad magic {magic:x?}"),
            Self::Version(version) => {
                write!(
                    f,
                    "test table version {version}, expected {}",
                    crate::VERSION
                )
            }
            Self::DescriptorSize(size) => {
                write!(f, "test descriptor size {size}, expected {STRIDE}")
            }
        }
    }
}

/// A descriptor sets flag bits this version does not know.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EntryError {
    pub index: usize,
    pub bits: u8,
}

impl fmt::Display for EntryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "test {}: unknown flag bits {:#04x}",
            self.index, self.bits
        )
    }
}

/// The descriptors of a test section whose header matched.
#[derive(Clone, Copy, Debug)]
pub struct Table<'a> {
    entries: &'a [RawDescriptor],
}

impl<'a> Table<'a> {
    pub fn parse(section: &'a [u8]) -> Result<Self, TableError> {
        let length_err = TableError::Length(section.len());

        let (header, rest) = Header::ref_from_prefix(section).map_err(|_| length_err)?;
        if header.magic != crate::MAGIC {
            return Err(TableError::Magic(header.magic));
        }
        if header.version.get() != crate::VERSION {
            return Err(TableError::Version(header.version.get()));
        }
        if usize::try_from(header.descriptor_size.get()) != Ok(STRIDE) {
            return Err(TableError::DescriptorSize(header.descriptor_size.get()));
        }
        let entries = <[RawDescriptor]>::ref_from_bytes(rest).map_err(|_| length_err)?;
        Ok(Self { entries })
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn entries(&self) -> impl Iterator<Item = Result<&'a RawDescriptor, EntryError>> + use<'a> {
        self.entries.iter().enumerate().map(|(index, raw)| {
            let unknown = raw.config.flags.bits() & !Flags::all().bits();
            if unknown != 0 {
                return Err(EntryError {
                    index,
                    bits: unknown,
                });
            }
            Ok(raw)
        })
    }
}

#[cfg(test)]
mod tests {
    use alloc::vec::Vec;
    use core::num::{NonZeroU16, NonZeroU32};

    use proptest::prelude::*;
    use test_host::config;

    use super::*;

    const HEADER: usize = size_of::<Header>();

    /// `header` and `descriptors` after `offset` junk bytes.
    fn section(offset: usize, header: Header, descriptors: &[RawDescriptor]) -> Vec<u8> {
        let mut out = alloc::vec![0xaa; offset];
        out.extend_from_slice(header.as_bytes());
        out.extend_from_slice(descriptors.as_bytes());
        out
    }

    fn descriptor(name_addr: u64, name_len: u64, config: TestConfig) -> RawDescriptor {
        RawDescriptor {
            name_addr: U64::new(name_addr),
            name_len: U64::new(name_len),
            config,
            _padding: 0,
            entry_addr: U64::new(0),
        }
    }

    fn test_config() -> impl Strategy<Value = TestConfig> {
        (
            proptest::option::of(any::<NonZeroU32>()),
            proptest::option::of(any::<NonZeroU16>()),
            any::<u8>().prop_map(Flags::from_bits_truncate),
        )
            .prop_map(|(timeout, cpus, flags)| {
                let mut config = TestConfig::new().with_flags(flags);
                if let Some(timeout) = timeout {
                    config = config.with_timeout_ms(timeout);
                }
                if let Some(cpus) = cpus {
                    config = config.with_cpus(cpus);
                }
                config
            })
    }

    mod table {
        use super::*;

        proptest! {
            #![proptest_config(config())]

            /// The harness reads straight out of the ELF file buffer, at any alignment.
            #[test]
            fn parse(
                offset in 0usize..8,
                descriptors in proptest::collection::vec(
                    (any::<u64>(), any::<u64>(), test_config())
                        .prop_map(|(addr, len, config)| descriptor(addr, len, config)),
                    0..6,
                ),
            ) {
                let bytes = section(offset, Header::CURRENT, &descriptors);
                let table = Table::parse(&bytes[offset..]).expect("valid table");
                prop_assert_eq!(table.len(), descriptors.len());
                let entries: Vec<_> = table.entries().collect::<Result<_, _>>().expect("valid entries");
                prop_assert_eq!(entries, descriptors.iter().collect::<Vec<_>>());
            }
        }

        #[test]
        fn rejects() {
            let one = [descriptor(0, 1, TestConfig::new())];
            let good = section(0, Header::CURRENT, &one);
            let with = |header: Header| section(0, header, &one);

            assert_eq!(
                Table::parse(&good[..HEADER - 1]).err(),
                Some(TableError::Length(HEADER - 1))
            );
            assert_eq!(
                Table::parse(&good[..good.len() - 1]).err(),
                Some(TableError::Length(good.len() - 1))
            );
            let magic = *b"MODOSTSX";
            assert_eq!(
                Table::parse(&with(Header {
                    magic,
                    ..Header::CURRENT
                }))
                .err(),
                Some(TableError::Magic(magic))
            );
            let version = crate::VERSION + 1;
            assert_eq!(
                Table::parse(&with(Header {
                    version: version.into(),
                    ..Header::CURRENT
                }))
                .err(),
                Some(TableError::Version(version))
            );
            let size = 8;
            assert_eq!(
                Table::parse(&with(Header {
                    descriptor_size: size.into(),
                    ..Header::CURRENT
                }))
                .err(),
                Some(TableError::DescriptorSize(size))
            );

            let flags = TestConfig::new().with_flags(Flags::from_bits_retain(0x88));
            let bytes = section(0, Header::CURRENT, &[descriptor(0, 1, flags)]);
            let table = Table::parse(&bytes).expect("header is fine");
            assert_eq!(
                table.entries().next(),
                Some(Err(EntryError {
                    index: 0,
                    bits: 0x80
                }))
            );
        }
    }
}
