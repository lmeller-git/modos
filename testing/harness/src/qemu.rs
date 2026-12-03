//! Boots test batches in QEMU and feeds their serial output to a [`Session`].

use core::time::Duration;
use std::{
    fs,
    io::{BufRead, BufReader, Read},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::mpsc,
    thread,
    time::Instant,
};

use anyhow::{Context, Result};
use ktest::RUN_KEY;
use tempfile::TempDir;

use crate::{
    elf::Test,
    plan::{Batch, Machine},
    session::{End, Report, Session},
};

/// Everything that stays the same between boots.
#[derive(Debug)]
pub(crate) struct Config {
    pub(crate) qemu: PathBuf,
    pub(crate) ovmf_code: PathBuf,
    /// After the defaults and before a test's own arguments, so they override e.g. `-m`.
    pub(crate) extra_args: Vec<String>,
    pub(crate) test_timeout: Duration,
    pub(crate) boot_timeout: Duration,
    /// Where each boot's coverage profraw goes, if collected.
    pub(crate) profraw_dir: Option<PathBuf>,
    /// Echo serial output while it arrives.
    pub(crate) verbose: bool,
}

/// A FAT directory QEMU presents as the boot disk; `limine.conf` is rewritten per boot.
#[derive(Debug)]
pub(crate) struct BootDir {
    dir: TempDir,
}

impl BootDir {
    pub(crate) fn new(kernel: &Path, efi: &Path, ovmf_vars: &Path) -> Result<Self> {
        let dir = tempfile::Builder::new().prefix("modos-test-").tempdir()?;
        let esp = dir.path().join("esp");
        fs::create_dir_all(esp.join("EFI/BOOT"))?;
        fs::create_dir_all(esp.join("boot/limine"))?;
        let copies = [
            (efi, esp.join("EFI/BOOT/BOOTX64.EFI")),
            (kernel, esp.join("boot/kernel")),
            (ovmf_vars, dir.path().join("ovmf-vars.fd")),
        ];
        for (from, to) in copies {
            fs::copy(from, &to).with_context(|| format!("copying {}", from.display()))?;
        }
        Ok(Self { dir })
    }

    fn esp(&self) -> PathBuf {
        self.dir.path().join("esp")
    }

    fn write_config(&self, cmdline: &str) -> Result<()> {
        let config = format!(
            "timeout: 0\n\n/modos\n    protocol: limine\n    kernel_path: boot():/boot/kernel\n    cmdline: {cmdline}\n"
        );
        Ok(fs::write(
            self.esp().join("boot/limine/limine.conf"),
            config,
        )?)
    }

    /// Headless QEMU booting this directory.
    fn command(&self, config: &Config, machine: &Machine) -> Command {
        let vars = self.dir.path().join("ovmf-vars.fd");
        let args = [
            "-M q35 -m 1G -no-reboot -serial stdio -nic none -display none".into(),
            "-device isa-debug-exit,iobase=0xf4,iosize=0x04".into(),
            // Without a boot index, OVMF may try PXE first and take a minute to give up.
            "-device virtio-blk-pci,drive=esp,bootindex=0".into(),
            format!("-smp {}", machine.cpus),
        ];
        // Paths may contain spaces, so they are never split.
        let drives = [
            format!(
                "if=pflash,unit=0,format=raw,readonly=on,file={}",
                config.ovmf_code.display()
            ),
            format!("if=pflash,unit=1,format=raw,file={}", vars.display()),
            format!(
                "if=none,id=esp,format=raw,readonly=on,file=fat:{}",
                self.esp().display()
            ),
        ];
        let mut command = Command::new(&config.qemu);
        command
            .args(
                args.iter()
                    .flat_map(|group: &String| group.split_ascii_whitespace()),
            )
            .args(drives.iter().flat_map(|drive| ["-drive", drive]))
            .args(&config.extra_args)
            .args(&machine.qemu_args);
        command
    }
}

/// Boots `batch` and collects its results.
pub(crate) fn run(config: &Config, dir: &BootDir, tests: &[Test], batch: &Batch) -> Result<Report> {
    let range = &batch.range;
    dir.write_config(&format!("{}={}..{}", RUN_KEY, range.start, range.end))?;
    let mut command = dir.command(config, &batch.machine);
    let profraw = config
        .profraw_dir
        .as_deref()
        .map(profraw_file)
        .transpose()?;
    if let Some(profraw) = &profraw {
        command
            .arg("-debugcon")
            .arg(format!("file:{}", profraw.display()));
    }
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("starting {}", config.qemu.display()))?;
    let lines = lines(&mut child);

    let mut session = Session::new(tests, batch.clone());
    let mut deadline = Instant::now() + config.boot_timeout;
    let mut running = None;
    // The kernel shuts down by itself after its last verdict, once coverage is dumped.
    let end = loop {
        let timeout = deadline.saturating_duration_since(Instant::now());
        match lines.recv_timeout(timeout) {
            Ok(line) => {
                if config.verbose {
                    println!("{line}");
                }
                session.line(&line);
                if session.running() != running {
                    running = session.running();
                    let limit = running.map_or(config.boot_timeout, |index| {
                        tests[index]
                            .config
                            .timeout_ms()
                            .map_or(config.test_timeout, |ms| {
                                Duration::from_millis(ms.get().into())
                            })
                    });
                    deadline = Instant::now() + limit;
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                child.kill()?;
                child.wait()?;
                break End::TimedOut;
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                break End::Exited(child.wait()?.code());
            }
        }
    };
    if let Some(profraw) = profraw {
        remove_if_empty(&profraw)?;
    }
    Ok(session.end(end))
}

/// A fresh `.profraw` path in `dir`, unique across concurrent harnesses.
fn profraw_file(dir: &Path) -> Result<PathBuf> {
    let file = tempfile::Builder::new()
        .prefix("modos-kernel-")
        .suffix(".profraw")
        .tempfile_in(dir)
        .with_context(|| format!("creating a profraw file in {}", dir.display()))?;
    Ok(file.into_temp_path().keep()?)
}

/// A boot that ended before its dump leaves an empty file, which llvm-profdata rejects.
fn remove_if_empty(profraw: &Path) -> Result<()> {
    if fs::metadata(profraw)?.len() == 0 {
        fs::remove_file(profraw)?;
    }
    Ok(())
}

/// Lines from stdout and stderr; disconnects once both close.
fn lines(child: &mut Child) -> mpsc::Receiver<String> {
    let (tx, rx) = mpsc::channel();
    forward(
        child.stdout.take().expect("stdout is piped"),
        "",
        tx.clone(),
    );
    forward(child.stderr.take().expect("stderr is piped"), "qemu: ", tx);
    rx
}

/// Sends the lines of `stream`, after `prefix`, until either side closes.
fn forward(stream: impl Read + Send + 'static, prefix: &'static str, tx: mpsc::Sender<String>) {
    thread::spawn(move || {
        for line in BufReader::new(stream).split(b'\n').map_while(Result::ok) {
            let line = String::from_utf8_lossy(&line);
            if tx
                .send(format!("{prefix}{}", line.trim_end_matches('\r')))
                .is_err()
            {
                break;
            }
        }
    });
}
