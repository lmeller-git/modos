//! Reads the test table out of a kernel ELF.

use anyhow::{Context, Result, bail};
use object::{Object, ObjectSection};
use test_types::{TestConfig, table};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Test {
    pub(crate) name: String,
    pub(crate) config: TestConfig,
}

/// The tests in table order; a test's position is its index on the kernel command line.
pub(crate) fn load_tests(image: &[u8]) -> Result<Vec<Test>> {
    let file = object::File::parse(image).context("parsing the kernel ELF")?;
    let section = file
        .section_by_name(test_types::SECTION)
        .filter(|section| section.size() > 0)
        .context(
            "no test table; is `--cfg kernel_test` set? An `RUSTFLAGS` variable overrides the \
             config's rustflags",
        )?;
    table::parse(section.data()?)?
        .iter()
        .map(|entry| {
            let bytes = read(&file, entry.name_addr(), entry.name_len())
                .with_context(|| format!("name of test at {:#x}", entry.name_addr()))?;
            Ok(Test {
                name: String::from_utf8(bytes.to_vec())?,
                config: entry.config,
            })
        })
        .collect()
}

/// `len` bytes at virtual address `addr`, from whichever section holds them.
fn read<'a>(file: &object::File<'a>, addr: u64, len: u64) -> Result<&'a [u8]> {
    for section in file.sections() {
        if let Some(bytes) = section.data_range(addr, len)? {
            return Ok(bytes);
        }
    }
    bail!("{len} bytes at {addr:#x} are outside every section")
}
