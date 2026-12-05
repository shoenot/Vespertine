use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

mod diagnostics;
mod disk;
mod ports;
use disk::ensure_disk_layout;

use clap::{Parser, Subcommand};

const TARGET_NAME: &str = "x86_64-unknown-none";
const PART_START: u64 = 2048;
const PART_SECTORS: u64 = 260_063;

const CORE_DAEMONS: &[&str] = &[
    "auth",
	"hesper",
	"vreg",
	"vlog",
    "posixer",
];

const BUNDLE_APPS: &[&str] = &[
    "details",
	"dt",
	"dusk",
	"ns",
	"nyx",
	"select",
	"stream",
	"sys",
	"table",
	"gloam",
    "vtest"
];

const DEV_USER_ROOT: &str = "Users/Dev";
const DEV_ROOT_OWNER: &str = "1000:1000";

static ASM_FILES: &[(&str, &str)] = &[
    ("lib/vk-hal/src/x86_64/fpu/fpu.asm", "fpu.o"),
    ("lib/vk-hal/src/x86_64/cpu/gdt.asm", "gdt.o"),
    ("lib/vk-hal/src/x86_64/interrupts/idt.asm", "idt.o"),
    ("lib/vk-hal/src/x86_64/task/switch.asm", "switch.o"),
    ("lib/vk-hal/src/x86_64/task/syscall.asm", "syscall.o"),
];

#[derive(Parser)]
#[command(name = "xtask", about = "vespertine build & run toolchain")]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// build os components
    Build {
        /// builds only kernel
        #[arg(long)]
        kernel: bool,

        /// builds only userland
        #[arg(long)]
        userland: bool,

        /// builds ports
        #[arg(long)]
        ports: bool,

        /// builds specific package
        #[arg(short, long)]
        package: Option<String>,
    },
    /// generate C ABI headers 
    Headers,
    /// build the native C library, install mlibc, and package the ports
    Ports,
    /// build and stage libvespertine and its C header
    Libvespertine,
    /// build and install mlibc into the disk assets
    Mlibc,
    /// rebuild ext2 partition image and update target/disk.img
    UpdateDisk,
    /// build bootable ISO image
    Iso {
        /// include kernel diagnostics in the ISO
        #[arg(long)]
        diagnostics: bool,
    },
    /// build everything
    Prep,
    /// run diagnostics and a native guest smoke test on one and four vCPUs
    Diagnostics,
    Run {
        /// launch QEMU with gdb stub and interrupt logging
        #[arg(long)]
        debug: bool,

        /// num cores for qemu
        #[arg(long, default_value_t = 2)]
        smp: u32,

        /// mem for qemu
        #[arg(long, default_value = "2G")]
        mem: String,

        /// disable kvm acceleration
        #[arg(long)]
        no_kvm: bool,
    },
    /// clean build artifacts
    Clean,
}

fn main() {
    if let Err(e) = run() {
        eprintln!("[ERROR] xtask failed: {}", e);
        std::process::exit(1);
    }
}

fn run() -> Result<(), String> {
    let cli = Cli::parse();
    let root = repo_root();

    let assets_disk = root.join("assets/disk");
    let stage = root.join("target/build_deps/disk");
    let disk = root.join("target/disk.img");
    let iso = root.join("target/build/kernel-x86_64.iso");

    match cli.command {
        Commands::Build { kernel, userland, ports, package } => {
            let build_all = !kernel && !userland && !ports && package.is_none();

            if build_all || kernel {
                build_kernel_asm(&root)?;
                build_kernel(&root, None)?;
            }

            if ports {
                ports::build_ports(&root, &assets_disk)?;
            }

            if build_all || userland {
                build_userland(&root, None, None, &assets_disk)?;
            } else if let Some(pkg) = package {
                build_userland(&root, Some(&pkg), None, &assets_disk)?;
            }
            Ok(())
        },
        Commands::Headers => build_headers(&root),
        Commands::Ports => ports::build_ports(&root, &assets_disk),
        Commands::Libvespertine => ports::build_libvespertine(&root, &assets_disk),
        Commands::Mlibc => ports::build_mlibc(&root, &assets_disk),
        Commands::UpdateDisk => {
            build_userland(&root, None, None, &assets_disk)?;
            stage_disk(&root, &stage)?;
            update_disk_image(&stage, &disk)
        },
        Commands::Iso { diagnostics } => {
            build_kernel_asm(&root)?;
            build_kernel(&root, diagnostics.then_some("diagnostics"))?;
            build_userland(&root, Some("hesper"), None, &assets_disk)?;
            build_iso(&root, &iso)
        },
        Commands::Prep => {
            build_kernel_asm(&root)?;
            build_kernel(&root, None)?;
            build_userland(&root, None, None, &assets_disk)?;
            stage_disk(&root, &stage)?;
            update_disk_image(&stage, &disk)?;
            build_iso(&root, &iso)?;
            Ok(())
        },
        Commands::Run { debug, smp, mem, no_kvm } => {
            run_qemu(&root, debug, smp, &mem, no_kvm)
        },
        Commands::Diagnostics => diagnostics::run(&root),
        Commands::Clean => clean(&root),
    }
}

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("failed to locate repo root")
        .to_path_buf()
}

fn run_cmd(mut cmd: Command, desc: &str) -> Result<(), String> {
    println!("[INFO] {}", desc);
    let status = cmd.status().map_err(|e| format!("failed to execute {}: {}", desc, e))?;
    if !status.success() {
        return Err(format!("{} exited with status {}", desc, status));
    }
    Ok(())
}

fn build_headers(root: &Path) -> Result<(), String> {
    let mut cmd = Command::new("make");
    cmd.current_dir(root).args(["-C", "lib"]);
    run_cmd(cmd, "generating ABI headers")
}

fn build_kernel_asm(root: &Path) -> Result<(), String> {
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

fn build_kernel(root: &Path, features: Option<&str>) -> Result<(), String> {
    let revision = Command::new("git")
        .current_dir(root)
        .args(["rev-parse", "--verify", "HEAD"])
        .output()
        .ok()
        .filter(|output| output.status.success())
        .and_then(|output| String::from_utf8(output.stdout).ok());

    let mut cmd = Command::new("cargo");
    cmd.current_dir(root).args([
        "build", "-p", "kernel", "--release", "--target", TARGET_NAME,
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

fn build_userland(
    root: &Path,
    specific_package: Option<&str>,
    features: Option<&str>,
    assets_disk: &Path,
) -> Result<(), String> {
    let mut cmd = Command::new("cargo");
    cmd.current_dir(root)
        .env(
            "RUSTFLAGS",
            format!(
                "-C relocation-model=static -C link-arg=-T{}",
                root.join("scripts/userland.ld").display()
            ),
        )
        .args(["build", "--release", "--target", TARGET_NAME]);

    if let Some(pkg) = specific_package {
        cmd.arg("-p").arg(pkg);
    } else {
        for pkg in CORE_DAEMONS.iter().chain(BUNDLE_APPS.iter()) {
            cmd.arg("-p").arg(pkg);
        }
    }
    if let Some(features) = features {
        cmd.args(["--features", features]);
    }
    run_cmd(cmd, "building userland package(s)")?;

    let release_dir = root.join("target").join(TARGET_NAME).join("release");

    // Core daemons -> /System/Core/<name>
    let sys_core = assets_disk.join("System/Core");
    create_dir(&sys_core)?;
    for &daemon in CORE_DAEMONS {
        if specific_package.is_none() || specific_package == Some(daemon) {
            let src = release_dir.join(daemon);
            let dst = sys_core.join(daemon);
            copy_file(&src, &dst)?;
        }
    }

    // App bundles -> /Programs/<app>.app/
    let programs_dir = assets_disk.join("Programs");
    for &app in BUNDLE_APPS {
        if specific_package.is_none() || specific_package == Some(app) {
            let bundle_dir = programs_dir.join(format!("{}.app", app));
            let bin_dir = bundle_dir.join("bin");
            create_dir(&bin_dir)?;

            let src_bin = release_dir.join(app);
            let dst_bin = bin_dir.join(app);
            copy_file(&src_bin, &dst_bin)?;

            let src_manifest = root.join("userland/programs").join(app).join("manifest.toml");
            let dst_manifest = bundle_dir.join("manifest.toml");
            copy_file(&src_manifest, &dst_manifest)?;
        }
    }
    Ok(())
}

fn create_dir(path: &Path) -> Result<(), String> {
    fs::create_dir_all(path).map_err(|e| format!("creating {}: {e}", path.display()))
}

fn remove_dir(path: &Path) -> Result<(), String> {
    match fs::remove_dir_all(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("removing {}: {e}", path.display())),
    }
}

fn copy_file(src: &Path, dst: &Path) -> Result<(), String> {
    fs::copy(src, dst).map(|_| ()).map_err(|e| {
        format!("copying {} to {}: {e}", src.display(), dst.display())
    })
}

fn stage_disk(root: &Path, stage: &Path) -> Result<(), String> {
    let assets = root.join("assets/disk");

    remove_dir(stage)?;
    create_dir(stage)?;

    let mut cp = Command::new("cp");
    cp.arg("-a").arg(format!("{}/.", assets.display())).arg(stage);
    run_cmd(cp, "mirroring assets/disk to staging tree")?;

    fs::create_dir_all(stage.join("Devices"))
        .map_err(|err| format!("creating devices directory: {err}"))?;
    fs::create_dir_all(stage.join("System/Services"))
        .map_err(|err| format!("creating system services directory: {err}"))?;
    fs::create_dir_all(stage.join("System/Logs"))
        .map_err(|err| format!("creating system logs directory: {err}"))?;
    let account_root = stage.join(DEV_USER_ROOT);
    for name in ["Home", "Config"] {
        let path = account_root.join(name);
        fs::create_dir_all(&path)
            .map_err(|err| format!("creating staged directory {}: {err}", path.display()))?;
    }
    Ok(())
}

fn update_disk_image(stage: &Path, disk_img: &Path) -> Result<(), String> {
    let partition_img = disk_img.with_extension("partition.img");
    ensure_disk_layout(disk_img)?;

    let mut dd_zero = Command::new("dd");
    dd_zero
        .args(["if=/dev/zero", "bs=512"])
        .arg(format!("count={}", PART_SECTORS))
        .arg(format!("of={}", partition_img.display()));
    run_cmd(dd_zero, "Zeroing partition image")?;

    let account_root = stage.join(DEV_USER_ROOT);
    let mke2fs_script = r#"
        chown -R 0:0 "$1"
        chmod 0755 "$1/Users"
        chmod 0700 "$3" "$3/Home" "$3/Config"
        chown -hR -P "$4" "$3"
        mke2fs -q -F -t ext2 -d "$1" "$2"
    "#;

    let mut fakeroot = Command::new("fakeroot");
    fakeroot
        .args(["sh", "-ec", mke2fs_script, "build-ext2"])
        .arg(stage)
        .arg(&partition_img)
        .arg(&account_root)
        .arg(DEV_ROOT_OWNER);

    run_cmd(fakeroot, "building ext2 partition with fakeroot mke2fs")?;

    let mut dd_splice = Command::new("dd");
    dd_splice
        .arg(format!("if={}", partition_img.display()))
        .arg(format!("of={}", disk_img.display()))
        .args([
            "bs=512",
            &format!("seek={}", PART_START),
            &format!("count={}", PART_SECTORS),
            "conv=notrunc",
        ]);
    let result = run_cmd(dd_splice, "splicing partition into disk image");
    let cleanup = fs::remove_file(&partition_img);
    result?;
    cleanup.map_err(|e| format!("removing {}: {e}", partition_img.display()))?;
    println!("[SUCCESS] {} updated.", disk_img.display());
    Ok(())
}

fn build_iso(root: &Path, iso_path: &Path) -> Result<(), String> {
    ensure_limine(root)?;

    let iso_root = iso_path.with_extension("root");
    remove_dir(&iso_root)?;
    create_dir(&iso_root.join("boot/limine"))?;
    create_dir(&iso_root.join("EFI/BOOT"))?;

    let kernel_elf = root.join("target").join(TARGET_NAME).join("release/kernel");
    copy_file(&kernel_elf, &iso_root.join("boot/kernel"))?;
    let hesper_elf = root.join("target").join(TARGET_NAME).join("release/hesper");
    copy_file(&hesper_elf, &iso_root.join("boot/vespertine.initrd"))?;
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
            "virtio-blk-pci,drive=disk0,disable-legacy=on",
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

fn run_qemu(root: &Path, debug: bool, smp: u32, mem: &str, no_kvm: bool) -> Result<(), String> {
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

    run_cmd(qemu, "running QEMU")
}

fn clean(root: &Path) -> Result<(), String> {
    let mut cargo = Command::new("cargo");
    cargo.current_dir(root).arg("clean");
    run_cmd(cargo, "cleaning Cargo artifacts")?;
    remove_dir(&root.join("iso_root"))?;
    remove_dir(&root.join("target/build"))?;
    println!("[SUCCESS] Clean complete.");
    Ok(())
}
