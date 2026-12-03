//! Reads the test table out of a kernel ELF.

use anyhow::{Context, Result, bail};
use ktest::{TestConfig, table};
use object::{Object, ObjectSection};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Test {
    pub(crate) name: String,
    pub(crate) config: TestConfig,
    /// Appended to the harness's QEMU arguments.
    pub(crate) qemu_args: Vec<String>,
}

/// The tests in table order; a test's position is its index on the kernel command line.
pub(crate) fn load_tests(image: &[u8]) -> Result<Vec<Test>> {
    let file = object::File::parse(image).context("parsing the kernel ELF")?;
    let section = file
        .section_by_name(ktest::SECTION)
        .filter(|section| section.size() > 0)
        .context(
            "no test table; is `--cfg kernel_test` set? An `RUSTFLAGS` variable overrides the \
             config's rustflags",
        )?;
    table::parse(section.data()?)?
        .iter()
        .map(|entry| {
            let name = read_str(&file, entry.name_addr(), entry.name_len())
                .with_context(|| format!("name of test at {:#x}", entry.name_addr()))?;
            let qemu_args = read_str(&file, entry.qemu_args_addr(), entry.qemu_args_len())
                .with_context(|| format!("QEMU arguments of test {name}"))?;
            Ok(Test {
                qemu_args: ktest::qemu_args(qemu_args).map(String::from).collect(),
                name: name.to_owned(),
                config: entry.config,
            })
        })
        .collect()
}

/// The UTF-8 string of `len` bytes at virtual address `addr`.
fn read_str<'a>(file: &object::File<'a>, addr: u64, len: u64) -> Result<&'a str> {
    Ok(str::from_utf8(read(file, addr, len)?)?)
}

/// `len` bytes at virtual address `addr`, from whichever section holds them.
fn read<'a>(file: &object::File<'a>, addr: u64, len: u64) -> Result<&'a [u8]> {
    // An empty `&str` may point anywhere, even outside every section.
    if len == 0 {
        return Ok(&[]);
    }
    for section in file.sections() {
        if let Some(bytes) = section.data_range(addr, len)? {
            return Ok(bytes);
        }
    }
    bail!("{len} bytes at {addr:#x} are outside every section")
}
