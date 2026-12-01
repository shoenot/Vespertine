use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::{
    build_iso, build_kernel, build_kernel_asm, build_userland, create_dir, ensure_ovmf,
    qemu_command, stage_disk, update_disk_image,
};

const SUCCESS_MARKER: &str = "VESPERTINE_DIAGNOSTICS_OK";
const KEYBOARD_READY: &str = "VESPERTINE_DIAGNOSTICS_KEYBOARD_READY";
const SUCCESS_EXIT_CODE: i32 = 33;
const BOOT_TIMEOUT: Duration = Duration::from_secs(120);

struct ScratchDir(PathBuf);

fn create_run_dir(parent: &Path) -> Result<PathBuf, String> {
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| format!("reading host clock: {e}"))?
        .as_nanos();
    let path = parent.join(format!("run-{}-{timestamp}", std::process::id()));
    fs::create_dir(&path).map_err(|e| format!("creating {}: {e}", path.display()))?;
    Ok(path)
}

impl Drop for ScratchDir {
    fn drop(&mut self) {
        if let Err(e) = fs::remove_dir_all(&self.0) {
            eprintln!("[WARN] Removing {}: {e}", self.0.display());
        }
    }
}

pub(crate) fn run(root: &Path) -> Result<(), String> {
    let logs = root.join("target/build/diagnostics");
    create_dir(&logs)?;
    let logs = create_run_dir(&logs)?;
    let scratch = ScratchDir(logs.join("work"));
    create_dir(&scratch.0)?;
    let stage = scratch.0.join("disk-tree");
    let iso = scratch.0.join("diagnostics.iso");

    build_kernel_asm(root)?;
    build_kernel(root, Some("host-diagnostics"))?;
    stage_disk(root, &stage)?;
    build_userland(root, None, Some("vtest/host-diagnostics"), &stage)?;
    build_iso(root, &iso)?;
    ensure_ovmf(root)?;

    let mut failures = Vec::new();
    for smp in [1, 4] {
        let disk = scratch.0.join(format!("{smp}cpu.img"));
        let serial = logs.join(format!("{smp}cpu.serial"));
        println!("[INFO] Running diagnostics with {smp} vCPU(s)");
        let result = update_disk_image(&stage, &disk)
            .and_then(|()| boot(root, &iso, &disk, &serial, smp));
        match result {
            Ok(()) => println!("[PASS] {smp} vCPU(s). Serial log: {}", serial.display()),
            Err(e) => failures.push(format!("{smp} vCPU(s): {e}")),
        }
    }

    if failures.is_empty() {
        Ok(())
    } else {
        Err(failures.join("\n"))
    }
}

fn boot(
    root: &Path,
    iso: &Path,
    disk: &Path,
    serial: &Path,
    smp: u32,
) -> Result<(), String> {
    fs::File::create(serial).map_err(|e| format!("creating {}: {e}", serial.display()))?;
    let backend = format!("file:{}", serial.display());
    let mut qemu = qemu_command(root, iso, disk, smp, "2G", false, &backend);
    qemu.args([
        "-display",
        "none",
        "-no-reboot",
        "-monitor",
        "stdio",
        "-device",
        "isa-debug-exit,iobase=0xf4,iosize=0x04",
    ]);

    let mut child = qemu.stdin(Stdio::piped()).stdout(Stdio::null()).spawn().map_err(|e| {
        format!("starting QEMU: {e}. Serial log: {}", serial.display())
    })?;
    let deadline = Instant::now() + BOOT_TIMEOUT;
    let mut keyboard_sent = false;
    let status = loop {
        let failure = match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => {
                let sent = if keyboard_sent {
                    Ok(false)
                } else {
                    send_keyboard_when_ready(&mut child, serial)
                };
                match sent {
                    Ok(sent) => {
                        keyboard_sent |= sent;
                        thread::sleep(Duration::from_millis(50));
                        continue;
                    },
                    Err(e) => e,
                }
            },
            Ok(None) => format!("QEMU timed out after {}s", BOOT_TIMEOUT.as_secs()),
            Err(e) => format!("checking QEMU status: {e}"),
        };
        let _ = child.kill();
        child.wait().map_err(|e| format!("{failure}. Reaping QEMU: {e}"))?;
        return Err(format!("{failure}. Serial log: {}", serial.display()));
    };

    let log = fs::read(serial).map_err(|e| format!("reading {}: {e}", serial.display()))?;
    let marker = String::from_utf8_lossy(&log)
        .lines()
        .any(|line| line == SUCCESS_MARKER);

    if status.code() != Some(SUCCESS_EXIT_CODE) || !marker || !keyboard_sent {
        return Err(format!(
            "QEMU exited with {status}, success marker present: {marker}, keyboard sent: {keyboard_sent}. Serial log: {}",
            serial.display()
        ));
    }
    Ok(())
}

fn send_keyboard_when_ready(child: &mut std::process::Child, serial: &Path) -> Result<bool, String> {
    let log = fs::read(serial).map_err(|e| format!("reading {}: {e}", serial.display()))?;
    if !String::from_utf8_lossy(&log).lines().any(|line| line == KEYBOARD_READY) {
        return Ok(false);
    }

    let mut monitor = child.stdin.take().ok_or("QEMU monitor input missing")?;
    monitor.write_all(b"sendkey a\n").map_err(|e| format!("injecting QEMU key: {e}"))?;
    Ok(true)
}
