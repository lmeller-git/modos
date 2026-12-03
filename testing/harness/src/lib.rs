//! Host side of the in-kernel tests: reads the test table from the kernel ELF, splits it into
//! boots, and reboots QEMU after every test that stops the kernel.

#![expect(clippy::std_instead_of_alloc, reason = "this is a std binary")]

use core::time::Duration;
use std::{
    collections::VecDeque,
    fs,
    path::{Path, PathBuf},
    process::ExitCode,
};

use anyhow::{Context, Result};
use clap::Parser;
use test_types::Flags;

use crate::{
    elf::Test,
    qemu::{BootDir, Config},
    session::{Outcome, TestResult},
};

mod elf;
mod plan;
mod qemu;
mod session;

/// Usable as cargo's target runner: cargo passes the kernel ELF first, then the args after `--`.
///
/// Selection and listing follow the libtest subset nextest relies on (`--list --format terse
/// [--ignored]`, `<name> --exact --nocapture`). Paths default from `MODOS_*` variables, which
/// `.cargo/config.toml` sets.
#[derive(Debug, Parser)]
struct Args {
    /// Kernel ELF built with `--cfg kernel_test`.
    kernel: PathBuf,
    /// Only run tests whose name contains this.
    filter: Option<String>,
    /// Match the filter against the whole name.
    #[arg(long)]
    exact: bool,
    /// Also run tests marked `ignore`.
    #[arg(long, conflicts_with = "ignored")]
    include_ignored: bool,
    /// Only run tests marked `ignore`.
    #[arg(long)]
    ignored: bool,
    /// List the selected tests instead of running them, as `<name>: test` lines.
    #[arg(long)]
    list: bool,
    /// The only list format; nextest asks for it.
    #[arg(long, value_parser = ["terse"], requires = "list")]
    format: Option<String>,
    /// Limine's `BOOTX64.EFI` (fetched by `make`).
    #[arg(long, env = "MODOS_LIMINE_EFI")]
    efi: PathBuf,
    #[arg(long, env = "MODOS_OVMF_CODE")]
    ovmf_code: PathBuf,
    /// Template; every run boots a private copy.
    #[arg(long, env = "MODOS_OVMF_VARS")]
    ovmf_vars: PathBuf,
    /// Cpus for tests without a `cpus` option.
    #[arg(long, default_value_t = 4)]
    cpus: u16,
    /// Per-test timeout for tests without a `timeout_ms` option.
    #[arg(long, default_value_t = 30_000)]
    timeout_ms: u64,
    /// Limit for boot and shutdown, outside any test.
    #[arg(long, default_value_t = 60_000)]
    boot_timeout_ms: u64,
    #[arg(long, env = "MODOS_QEMU", default_value = "qemu-system-x86_64")]
    qemu: PathBuf,
    /// Extra QEMU arguments, split at whitespace; e.g. `-enable-kvm -cpu host` or `-m 2G`.
    #[arg(long, env = "MODOS_QEMU_ARGS", default_value = "")]
    qemu_flags: String,
    /// Coverage kernels dump a profraw per boot into this pattern's directory (cargo-llvm-cov
    /// sets it).
    #[arg(long, env = "LLVM_PROFILE_FILE")]
    profile_file: Option<PathBuf>,
    /// Echo all serial output as it arrives.
    #[arg(long, short, visible_alias = "nocapture")]
    verbose: bool,
}

/// libtest's exit code for failed tests.
const TESTS_FAILED: u8 = 101;

/// Runs the tests of the kernel named on the command line.
pub fn main() -> ExitCode {
    match run(Args::parse()) {
        Ok(code) => code,
        Err(err) => {
            eprintln!("error: {err:#}");
            ExitCode::from(2)
        }
    }
}

fn run(args: Args) -> Result<ExitCode> {
    let image =
        fs::read(&args.kernel).with_context(|| format!("reading {}", args.kernel.display()))?;
    let tests = elf::load_tests(&image)
        .with_context(|| format!("reading the tests of {}", args.kernel.display()))?;
    if args.list {
        for test in tests.iter().filter(|test| selects(&args, test)) {
            println!("{}: test", test.name);
        }
        return Ok(ExitCode::SUCCESS);
    }

    let dir = BootDir::new(&args.kernel, &args.efi, &args.ovmf_vars)
        .context("preparing the boot directory (`make test-qemu` fetches Limine and OVMF)")?;
    let config = Config {
        qemu: args.qemu.clone(),
        ovmf_code: args.ovmf_code.clone(),
        extra_args: args
            .qemu_flags
            .split_ascii_whitespace()
            .map(String::from)
            .collect(),
        test_timeout: Duration::from_millis(args.timeout_ms),
        boot_timeout: Duration::from_millis(args.boot_timeout_ms),
        profraw_dir: args
            .profile_file
            .as_deref()
            .and_then(Path::parent)
            .map(Path::to_owned),
        verbose: args.verbose,
    };
    run_tests(&args, &config, &dir, &tests)
}

fn run_tests(args: &Args, config: &Config, dir: &BootDir, tests: &[Test]) -> Result<ExitCode> {
    let selected: Vec<bool> = tests.iter().map(|test| selects(args, test)).collect();
    let mut queue: VecDeque<_> = plan::batches(tests, &selected, args.cpus).into();
    let total = selected.iter().filter(|&&s| s).count();
    println!(
        "running {total} of {} kernel tests, {} boots planned",
        tests.len(),
        queue.len()
    );

    let mut failures = Vec::new();
    let mut passed = 0;
    let mut boots = 0;
    // Stops the run, after the results so far are printed.
    let mut boot_error = None;
    while let Some(batch) = queue.pop_front() {
        boots += 1;
        let report = qemu::run(config, dir, tests, &batch)?;
        for result in report.results {
            let test = &tests[result.index];
            match &result.outcome {
                Outcome::Pass => {
                    passed += 1;
                    println!("test {} ... ok", test.name);
                }
                outcome => {
                    println!("test {} ... FAILED ({})", test.name, describe(outcome));
                    failures.push(result);
                }
            }
        }
        if let Some(error) = report.error {
            print_output("boot output", &report.boot_output);
            boot_error = Some(anyhow::anyhow!("boot of tests {:?}: {error}", batch.range));
            break;
        }
        if let Some(rest) = report.rest {
            queue.push_front(rest);
        }
    }

    for TestResult { index, output, .. } in &failures {
        print_output(&tests[*index].name, output);
    }
    let failed = failures.len();
    println!(
        "\nkernel tests: {passed} passed; {failed} failed; {} not run; {boots} boots",
        tests.len() - passed - failed
    );
    if let Some(error) = boot_error {
        return Err(error);
    }
    Ok(if failed == 0 {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(TESTS_FAILED)
    })
}

fn selects(args: &Args, test: &Test) -> bool {
    let matches = args.filter.as_deref().is_none_or(|filter| {
        if args.exact {
            test.name == filter
        } else {
            test.name.contains(filter)
        }
    });
    let ignored = test.config.flags.contains(Flags::IGNORE);
    matches && (args.include_ignored || ignored == args.ignored)
}

fn describe(outcome: &Outcome) -> String {
    match outcome {
        Outcome::Pass => "passed".into(),
        Outcome::Fail => "failed".into(),
        Outcome::TimedOut => "timed out".into(),
        Outcome::Crashed(code) => format!("QEMU exited with {code:?}"),
    }
}

fn print_output(title: &str, lines: &[String]) {
    println!("\n---- {title} ----");
    for line in lines {
        println!("{line}");
    }
}
