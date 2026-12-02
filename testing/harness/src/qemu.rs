//! Boots the kernel in QEMU: test batches, whose serial output feeds a [`Session`], or one
//! plain interactive boot.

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
use tempfile::TempDir;
use test_types::RUN_KEY;

use crate::{
    elf::Test,
    plan::Batch,
    session::{End, Report, Session},
};

/// Everything that stays the same between boots.
#[derive(Debug)]
pub(crate) struct Config {
    pub(crate) qemu: PathBuf,
    pub(crate) ovmf_code: PathBuf,
    pub(crate) memory: String,
    /// Cpus of a plain boot.
    pub(crate) cpus: u16,
    pub(crate) extra_args: Vec<String>,
    pub(crate) test_timeout: Duration,
    pub(crate) boot_timeout: Duration,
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

    /// QEMU booting this directory; `extra_args` come before the user's.
    fn command(&self, config: &Config, cpus: u16, extra_args: &str) -> Command {
        let vars = self.dir.path().join("ovmf-vars.fd");
        let args = [
            "-M q35 -no-reboot -serial stdio -nic none".into(),
            "-device isa-debug-exit,iobase=0xf4,iosize=0x04".into(),
            // Without a boot index, OVMF may try PXE first and take a minute to give up.
            "-device virtio-blk-pci,drive=esp,bootindex=0".into(),
            format!("-m {} -smp {cpus} {extra_args}", config.memory),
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
            .args(&config.extra_args);
        command
    }
}

/// QEMU's exit code when the kernel shuts down with `ExitCode::Success`.
pub(crate) const SUCCESS: i32 = 33;

/// Boots once with the terminal attached; returns QEMU's exit code.
pub(crate) fn boot(config: &Config, dir: &BootDir) -> Result<Option<i32>> {
    dir.write_config("")?;
    let status = dir
        .command(config, config.cpus, "")
        .status()
        .with_context(|| format!("starting {}", config.qemu.display()))?;
    Ok(status.code())
}

/// Boots `batch` headless and collects its results.
pub(crate) fn run(config: &Config, dir: &BootDir, tests: &[Test], batch: &Batch) -> Result<Report> {
    let range = &batch.range;
    dir.write_config(&format!("{}={}..{}", RUN_KEY, range.start, range.end))?;
    let mut child = dir
        .command(config, batch.machine.cpus, "-display none")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("starting {}", config.qemu.display()))?;
    let lines = lines(&mut child);

    let mut session = Session::new(batch.clone());
    let mut deadline = Instant::now() + config.boot_timeout;
    let mut running = None;
    let end = loop {
        if session.finished() {
            break stop(&mut child, End::Exited)?;
        }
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
            Err(mpsc::RecvTimeoutError::Timeout) => break stop(&mut child, |_| End::TimedOut)?,
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                break End::Exited(child.wait()?.code());
            }
        }
    };
    Ok(session.end(end))
}

/// Kills QEMU if it still runs.
fn stop(child: &mut Child, end: impl FnOnce(Option<i32>) -> End) -> Result<End> {
    if let Some(status) = child.try_wait()? {
        return Ok(end(status.code()));
    }
    child.kill()?;
    Ok(end(child.wait()?.code()))
}

/// Lines from stdout and stderr; disconnects once both close.
fn lines(child: &mut Child) -> mpsc::Receiver<String> {
    let (tx, rx) = mpsc::channel();
    let stdout = child
        .stdout
        .take()
        .map(|s| Box::new(s) as Box<dyn Read + Send>);
    let stderr = child
        .stderr
        .take()
        .map(|s| Box::new(s) as Box<dyn Read + Send>);
    for (stream, prefix) in [(stdout, ""), (stderr, "qemu: ")] {
        let Some(stream) = stream else { continue };
        let tx = tx.clone();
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
    rx
}
