//! Host side of the in-kernel tests: reads the test table from the kernel ELF, splits it into
//! boots, and reboots QEMU after every test that stops the kernel.

#![expect(clippy::std_instead_of_alloc, reason = "this is a std binary")]

use core::time::Duration;
use std::{collections::VecDeque, fs, path::PathBuf, process::ExitCode};

use anyhow::{Context, Result};
use clap::Parser;
use test_types::Flags;

use crate::{
    elf::Test,
    plan::Machine,
    qemu::{BootDir, Config},
    session::{Outcome, TestResult},
};

mod elf;
mod plan;
mod qemu;
mod session;

/// Usable as cargo's target runner: cargo passes the kernel ELF first, then the args after `--`.
///
/// Paths default from `MODOS_*` variables, which `.cargo/config.toml` sets.
#[derive(Debug, Parser)]
struct Args {
    /// Kernel ELF. Without a test table (no `--cfg kernel_test`) it is booted once.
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
    /// List the tests instead of running them.
    #[arg(long)]
    list: bool,
    /// Fail if the kernel has no test table instead of booting it.
    #[arg(long, env = "MODOS_EXPECT_TESTS")]
    expect_tests: bool,
    /// Limine's `BOOTX64.EFI` (fetched by `make`).
    #[arg(long, env = "MODOS_LIMINE_EFI")]
    efi: PathBuf,
    #[arg(long, env = "MODOS_OVMF_CODE")]
    ovmf_code: PathBuf,
    /// Template; every run boots a private copy.
    #[arg(long, env = "MODOS_OVMF_VARS")]
    ovmf_vars: PathBuf,
    /// Cpus for tests without a `cpus` option, and for a plain boot.
    #[arg(long, default_value_t = 4)]
    cpus: u16,
    #[arg(long, default_value = "1G")]
    memory: String,
    /// Per-test timeout for tests without a `timeout_ms` option.
    #[arg(long, default_value_t = 30_000)]
    timeout_ms: u64,
    /// Limit for boot and shutdown, outside any test.
    #[arg(long, default_value_t = 60_000)]
    boot_timeout_ms: u64,
    #[arg(long, env = "MODOS_QEMU", default_value = "qemu-system-x86_64")]
    qemu: PathBuf,
    /// Extra QEMU arguments, split at whitespace; e.g. `-enable-kvm -cpu host`.
    #[arg(long, env = "MODOS_QEMU_ARGS", default_value = "")]
    qemu_flags: String,
    /// Echo all serial output.
    #[arg(long, short)]
    verbose: bool,
    #[command(flatten)]
    libtest: Libtest,
    /// Extra QEMU arguments after `--`, kept whole.
    #[arg(last = true)]
    qemu_args: Vec<String>,
}

/// libtest flags that tools pass to any test binary; accepted and ignored.
#[derive(Debug, clap::Args)]
struct Libtest {
    #[arg(long, hide = true)]
    nocapture: bool,
    #[arg(long, hide = true)]
    show_output: bool,
    #[arg(long, short, hide = true)]
    quiet: bool,
    #[arg(long, hide = true)]
    test_threads: Option<String>,
    #[arg(long, hide = true)]
    color: Option<String>,
    #[arg(long, hide = true)]
    format: Option<String>,
    #[arg(short = 'Z', hide = true)]
    unstable: Vec<String>,
}

/// libtest's exit code for failed tests.
const TESTS_FAILED: u8 = 101;

fn main() -> ExitCode {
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
    let tests = elf::load_tests(&image)?;
    let boot_dir = || {
        BootDir::new(&args.kernel, &args.efi, &args.ovmf_vars)
            .context("preparing the boot directory (`make test-qemu` fetches Limine and OVMF)")
    };
    let config = Config {
        qemu: args.qemu.clone(),
        ovmf_code: args.ovmf_code.clone(),
        memory: args.memory.clone(),
        cpus: args.cpus,
        extra_args: args
            .qemu_flags
            .split_ascii_whitespace()
            .map(String::from)
            .chain(args.qemu_args.iter().cloned())
            .collect(),
        test_timeout: Duration::from_millis(args.timeout_ms),
        boot_timeout: Duration::from_millis(args.boot_timeout_ms),
        verbose: args.verbose,
    };
    match tests {
        Some(tests) if args.list => {
            for (index, test) in tests.iter().enumerate() {
                println!("{index:4} {}{}", test.name, flags(test));
            }
            Ok(ExitCode::SUCCESS)
        }
        Some(tests) => run_tests(&args, &config, &boot_dir()?, &tests),
        None if args.expect_tests || args.list => anyhow::bail!(
            "{} has no test table; is `--cfg kernel_test` set? An `RUSTFLAGS` variable \
             overrides the config's rustflags",
            args.kernel.display()
        ),
        None => match qemu::boot(&config, &boot_dir()?)? {
            Some(qemu::SUCCESS) => Ok(ExitCode::SUCCESS),
            code => {
                eprintln!("QEMU exited with {code:?}");
                Ok(ExitCode::FAILURE)
            }
        },
    }
}

fn run_tests(args: &Args, config: &Config, dir: &BootDir, tests: &[Test]) -> Result<ExitCode> {
    let selected: Vec<bool> = tests.iter().map(|test| selects(args, test)).collect();
    let mut queue: VecDeque<_> =
        plan::batches(tests, &selected, Machine { cpus: args.cpus }).into();
    let total = selected.iter().filter(|&&s| s).count();
    println!(
        "running {total} of {} kernel tests, {} boots planned",
        tests.len(),
        queue.len()
    );

    let mut failures = Vec::new();
    let mut passed = 0;
    let mut boots = 0;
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
            anyhow::bail!("boot of tests {:?}: {error}", batch.range);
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
        tests.len() - total
    );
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

fn flags(test: &Test) -> String {
    let config = &test.config;
    let mut out = String::new();
    for (name, _) in config.flags.iter_names() {
        out.push_str(&format!(" [{}]", name.to_lowercase()));
    }
    if let Some(cpus) = config.cpus() {
        out.push_str(&format!(" [cpus = {cpus}]"));
    }
    if let Some(ms) = config.timeout_ms() {
        out.push_str(&format!(" [timeout_ms = {ms}]"));
    }
    out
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
