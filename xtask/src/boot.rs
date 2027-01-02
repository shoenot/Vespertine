use vespertine_abi::PartitionGuid;

use crate::{KERNEL_TARGET, USERLAND_TARGET, copy_file, create_dir, remove_dir, run_cmd};
use std::{fmt::format, path::Path, process::Command};

static ASM_FILES: &[(&str, &str)] = &[
    ("lib/vk-hal/src/x86_64/fpu/fpu.asm", "fpu.o"),
    ("lib/vk-hal/src/x86_64/cpu/gdt.asm", "gdt.o"),
    ("lib/vk-hal/src/x86_64/interrupts/idt.asm", "idt.o"),
    ("lib/vk-hal/src/x86_64/task/switch.asm", "switch.o"),
    ("lib/vk-hal/src/x86_64/task/syscall.asm", "syscall.o"),
];

pub const BOOT_BUNDLES: &[&str] = &["svcmgr", "devmgr", "volmgr", ];
pub const BOOT_DRIVERS: &[&str] = &["virtioblk"];

fn strip(src: &Path, dst: &Path) -> Result<(), String> {
    let mut objcopy = Command::new("objcopy");
    objcopy.arg("--strip-debug").arg(src).arg(dst);
    run_cmd(objcopy, &format!("stripping {}", src.display()))
}

fn build_boot_archive(root: &Path, output: &Path, volume: PartitionGuid) -> Result<(), String> {
    let release = root.join("target").join(USERLAND_TARGET).join("release");
    let stage = root.join("target/build/bootfs");
    remove_dir(&stage)?;
    create_dir(&stage)?;

    std::fs::write(stage.join("boot.toml"), format!("root = \"{volume}\"\n"))
        .map_err(|e| format!("writing boot.toml: {e}"))?;

    strip(&release.join("dawn"), &stage.join("dawn"))?;
    for name in BOOT_BUNDLES {
        let bundle = stage.join(format!("System/Core/{name}.sys"));
        create_dir(&bundle.join("bin"))?;
        strip(&release.join(name), &bundle.join("bin").join(name))?;
        copy_file(&root.join("userland/system").join(name).join("manifest.toml"), &bundle.join("manifest.toml"))?;
    }
    for name in BOOT_DRIVERS {
        let source = root.join("userland/drivers").join(name);
        let bundle = stage.join(format!("System/Drivers/{name}.sys"));
        create_dir(&bundle.join("bin"))?;
        strip(&release.join(name), &bundle.join("bin").join(name))?;
        for file in ["manifest.toml", "driver.toml"] {
            copy_file(&source.join(file), &bundle.join(file))?;
        }
    }

    let mut tar = Command::new("tar");
    tar.args(["--format=ustar", "--sort=name", "--owner=0", "--group=0", "--numeric-owner", "--mtime=@0"])
        .arg("-C")
        .arg(&stage)
        .arg("-cf")
        .arg(output)
        .args(["boot.toml", "dawn", "System"]);
    run_cmd(tar, "creating the boot archive")
}

pub(crate) fn build_kernel_asm(root: &Path) -> Result<(), String> {
    let obj_dir = root.join("target/build");
    create_dir(&obj_dir)?;

    for (src, out) in ASM_FILES {
        let mut cmd = Command::new("nasm");
        cmd.args(["-f", "elf64"])
            .arg(root.join(src))
            .arg("-o")
            .arg(obj_dir.join(out));
        run_cmd(cmd, &format!("assembling {}", src))?;
    }
    Ok(())
}

pub(crate) fn build_kernel(root: &Path, features: Option<&str>) -> Result<(), String> {
    let revision = Command::new("git")
        .current_dir(root)
        .args(["rev-parse", "--verify", "HEAD"])
        .output()
        .ok()
        .filter(|output| output.status.success())
        .and_then(|output| String::from_utf8(output.stdout).ok());

    let mut cmd = Command::new("cargo");
    cmd.current_dir(root).args([
        "build",
        "-p",
        "kernel",
        "--release",
        "--target",
        KERNEL_TARGET,
    ]);

    match revision.as_deref().map(str::trim) {
        Some(commit) if !commit.is_empty() => cmd.env("VESPERTINE_KERNEL_COMMIT", commit),
        _ => cmd.env_remove("VESPERTINE_KERNEL_COMMIT"),
    };

    if let Some(features) = features {
        cmd.args(["--features", features]);
    }
    run_cmd(cmd, "building kernel")
}

pub(crate) fn build_iso(root: &Path, iso_path: &Path, disk: &Path, root_slot: u32) -> Result<(), String> {
    ensure_limine(root)?;

    let iso_root = iso_path.with_extension("root");
    remove_dir(&iso_root)?;
    create_dir(&iso_root.join("boot/limine"))?;
    create_dir(&iso_root.join("EFI/BOOT"))?;

    let kernel_elf = root.join("target").join(KERNEL_TARGET).join("release/kernel");
    copy_file(&kernel_elf, &iso_root.join("boot/kernel"))?;
    let volume = crate::disk::root_guid(disk, root_slot)?;
    build_boot_archive(root, &iso_root.join("boot/vespertine.initrd"), volume)?;

    copy_file(
        &root.join("assets/limine.conf"),
        &iso_root.join("boot/limine/limine.conf"),
    )?;

    let limine_dir = root.join("target/build_deps/limine");
    copy_file(
        &limine_dir.join("limine-uefi-cd.bin"),
        &iso_root.join("boot/limine/limine-uefi-cd.bin"),
    )?;
    copy_file(
        &limine_dir.join("BOOTX64.EFI"),
        &iso_root.join("EFI/BOOT/BOOTX64.EFI"),
    )?;

    let mut xorriso = Command::new("xorriso");
    xorriso
        .args([
            "-report_about",
            "FAILURE",
            "-as",
            "mkisofs",
            "--efi-boot",
            "boot/limine/limine-uefi-cd.bin",
            "-efi-boot-part",
            "--efi-boot-image",
            "--protective-msdos-label",
        ])
        .arg(&iso_root)
        .arg("-o")
        .arg(iso_path);
    let result = run_cmd(xorriso, "generating bootable ISO with xorriso");
    let cleanup = remove_dir(&iso_root);
    result.and(cleanup)
}

fn ensure_limine(root: &Path) -> Result<(), String> {
    let limine_dir = root.join("target/build_deps/limine");
    let uefi_cd = limine_dir.join("limine-uefi-cd.bin");
    let bootx64 = limine_dir.join("BOOTX64.EFI");

    if uefi_cd.exists() && bootx64.exists() {
        return Ok(());
    }

    create_dir(&limine_dir)?;
    let sh_cmd = format!(
        "curl -sL https://github.com/limine-bootloader/limine/releases/latest/download/limine-binary.tar.gz | tar -xz --strip-components=1 -C \"{}\"",
        limine_dir.display()
    );
    let mut sh = Command::new("sh");
    sh.args(["-c", &sh_cmd]);
    run_cmd(sh, "Downloading Limine UEFI binaries")
}

fn ensure_ovmf(root: &Path) -> Result<(), String> {
    let ovmf_file = root.join("target/build_deps/edk2-ovmf-bins/ovmf-code-x86_64.fd");
    if ovmf_file.exists() {
        return Ok(());
    }

    let deps_dir = root.join("target/build_deps");
    create_dir(&deps_dir)?;
    let sh_cmd = format!(
        "curl -L https://github.com/osdev0/edk2-ovmf-nightly/releases/latest/download/edk2-ovmf-bins.tar.gz | tar -xzf - -C \"{}\"",
        deps_dir.display()
    );
    let mut sh = Command::new("sh");
    sh.args(["-c", &sh_cmd]);
    run_cmd(sh, "Extracting OVMF x86_64 firmware")
}

fn qemu_command(
    root: &Path,
    iso: &Path,
    disk: &Path,
    smp: u32,
    mem: &str,
    no_kvm: bool,
    serial: &str,
) -> Command {
    let mut qemu = Command::new("qemu-system-x86_64");
    // QEMU uses a doubled comma for literal commas in -drive values.
    let disk_path = disk.display().to_string().replace(',', ",,");
    qemu.current_dir(root)
        .args([
            "-M",
            "q35",
            "-drive",
            "if=pflash,unit=0,format=raw,file=target/build_deps/edk2-ovmf-bins/ovmf-code-x86_64.fd,readonly=on",
            "-cdrom",
        ])
        .arg(iso)
        .arg("-drive")
        .arg(format!("file={disk_path},format=raw,id=disk0,if=none"))
        .args([
            "-device",
            "pcie-root-port,id=disk_port,chassis=1",
            "-device",
            "virtio-blk-pci,drive=disk0,bus=disk_port,disable-legacy=on",
            "-netdev",
            "user,id=net0",
            "-device",
            "e1000e,netdev=net0",
            "-cpu",
            "host,migratable=no,+invtsc",
            "-smp",
            &smp.to_string(),
            "-m",
            mem,
            "-serial",
            serial,
        ]);

    if !no_kvm {
        qemu.args(["-accel", "kvm"]);
    }
    qemu
}

pub(crate) fn run_qemu(
    root: &Path,
    debug: bool,
    netdump: bool,
    smp: u32,
    mem: &str,
    no_kvm: bool,
) -> Result<(), String> {
    ensure_ovmf(root)?;
    let mut qemu = qemu_command(
        root,
        &root.join("target/build/kernel-x86_64.iso"),
        &root.join("target/disk.img"),
        smp,
        mem,
        no_kvm,
        "stdio",
    );

    if debug {
        qemu.args([
            "-no-reboot",
            "-no-shutdown",
            "-d",
            "int",
            "-D",
            "qemu_idt.log",
            "-s",
            "-S",
        ]);
    }

    if netdump {
        qemu.args(["-object", "filter-dump,id=dump0,netdev=net0,file=target/net.pcap"]);
    }

    run_cmd(qemu, "running QEMU")
}
