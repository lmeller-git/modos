//! Reads the test table out of a kernel ELF.

use anyhow::{Context, Result, anyhow, bail};
use object::{Object, ObjectSection};
use test_types::{TestConfig, table::Table};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Test {
    pub(crate) name: String,
    pub(crate) config: TestConfig,
}

/// The tests in table order; a test's position is its index on the kernel command line.
///
/// `None` if the kernel has no test table, i.e. was built without `--cfg kernel_test`.
pub(crate) fn load_tests(image: &[u8]) -> Result<Option<Vec<Test>>> {
    let file = object::File::parse(image).context("parsing the kernel ELF")?;
    let Some(section) = file
        .section_by_name(test_types::SECTION)
        .filter(|section| section.size() > 0)
    else {
        return Ok(None);
    };
    let table = Table::parse(section.data()?).map_err(|err| anyhow!("{err}"))?;
    table
        .entries()
        .map(|entry| {
            let entry = entry.map_err(|err| anyhow!("{err}"))?;
            let bytes = read(&file, entry.name_addr(), entry.name_len())
                .with_context(|| format!("name of test at {:#x}", entry.name_addr()))?;
            Ok(Test {
                name: String::from_utf8(bytes.to_vec())?,
                config: entry.config,
            })
        })
        .collect::<Result<_>>()
        .map(Some)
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
