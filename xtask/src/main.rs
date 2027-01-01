use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

mod abi;
mod boot;
mod disk;
mod mlibc;
mod native;
mod packages;
mod ports;
mod runtimes;
use boot::{build_iso, build_kernel, build_kernel_asm, run_qemu};
use disk::{pull_partition, push_files, refresh_disk, reset_disk};

use clap::{Parser, Subcommand};

use crate::boot::BOOT_BUNDLES;
use crate::boot::BOOT_DRIVERS;

pub const TOOLCHAIN_DIR: &str = "projects/vespertine/toolchain";

const KERNEL_TARGET: &str = "x86_64-unknown-none";
const USERLAND_TARGET: &str = "x86_64-unknown-vespertine";

fn userland_target(root: &Path, cargo: &mut Command, crates: &str) {
    cargo
        .arg("--target")
        .arg(root.join("targets").join(USERLAND_TARGET).with_extension("json"))
        .arg("-Zjson-target-spec")
        .arg(format!("-Zbuild-std={crates}"))
        .arg("-Zbuild-std-features=compiler-builtins-mem");
}

#[derive(Parser)]
#[command(name = "xtask", about = "vespertine build & run toolchain")]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// build the kernel, native programs and native packages
    Build,
    /// build named ports and their prerequisites, or everything if no args
    Ports { names: Vec<String> },
    /// bootstrap libvespertine and mlibc
    Mlibc,
    Abi {
        #[arg(long)]
        check: bool,
    },
    /// libc++ 
    Runtimes,
    /// refresh the kernel/dawn iso and the disk repository
    Update,
    /// replace ext2 with a freshly seeded base system
    Reset,
    /// extract the root partition into the host destination
    Pull {
        #[arg(default_value = "target/pulled")]
        dest: PathBuf,
    },
    /// copy a host file or directory onto the disk at a guest path, keeping everything else
    Push {
        /// host file or directory
        source: PathBuf,
        /// absolute guest path it becomes, e.g. /Users/Dev/Home/.vimrc
        guest: PathBuf,
    },
    /// build bootable iso image
    Iso {
        #[arg(long)]
        diagnostics: bool,

        #[arg(long, default_value = "target/disk.img")]
        disk: PathBuf,

        #[arg(long, default_value_t = 1)]
        root_slot: u32,

        #[arg(long, default_value = "target/build/kernel-x86_64.iso")]
        output: PathBuf,
    },
    Run {
        /// launch QEMU with gdb stub and interrupt logging
        #[arg(long)]
        debug: bool,

        #[arg(long)]
        netdump: bool,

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

    let stage = root.join("target/build_deps/disk");
    let disk = root.join("target/disk.img");
    let iso = root.join("target/build/kernel-x86_64.iso");

    match cli.command {
        Commands::Build => build(&root),
        Commands::Ports { names } => ports::build_ports(&root, &names),
        Commands::Mlibc => mlibc::build_mlibc(&root),
        Commands::Abi { check } => abi::sync(&root, check),
        Commands::Runtimes => runtimes::package_runtimes(&root),
        Commands::Update => {
            build(&root)?;
            refresh_disk(&root, &stage, &disk)?;
            build_iso(&root, &iso, &disk, 1)
        },
        Commands::Reset => reset_disk(&root, &stage, &disk),
        Commands::Pull { dest } => pull_partition(&disk, &root.join(dest)),
        Commands::Push { source, guest } => push_files(&stage, &disk, &source, &guest),
        Commands::Iso { diagnostics, disk, root_slot, output } => {
            build_kernel_asm(&root)?;
            build_kernel(&root, diagnostics.then_some("diagnostics"))?;
            let names: Vec<String> = ["dawn"].iter().chain(BOOT_BUNDLES).chain(BOOT_DRIVERS).map(|name| name.to_string()).collect();
            native::compile(&root, &names)?;
            build_iso(&root, &root.join(output), &root.join(disk), root_slot)
        },
        Commands::Run {
            debug,
            netdump,
            smp,
            mem,
            no_kvm,
        } => run_qemu(&root, debug, netdump, smp, &mem, no_kvm),
        Commands::Clean => clean(&root),
    }
}

fn build(root: &Path) -> Result<(), String> {
    if let Err(e) = abi::sync(root, true) {
        eprintln!("[WARN] {e}. Run cargo x abi");
    }
    build_kernel_asm(root)?;
    build_kernel(root, None)?;
    native::build(root)
}

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("failed to locate repo root")
        .to_path_buf()
}

fn run_cmd(mut cmd: Command, desc: &str) -> Result<(), String> {
    println!("[INFO] {}", desc);
    let status = cmd
        .status()
        .map_err(|e| format!("failed to execute {}: {}", desc, e))?;
    if !status.success() {
        return Err(format!("{} exited with status {}", desc, status));
    }
    Ok(())
}

pub(crate) fn checkout(
    variable: &str,
    default: &str,
    required_file: &str,
) -> Result<PathBuf, String> {
    let path = match env::var_os(variable) {
        Some(path) => PathBuf::from(path),
        None if Path::new(default).is_absolute() => PathBuf::from(default),
        None => PathBuf::from(
            env::var_os("HOME").ok_or_else(|| format!("set {variable} to the source checkout"))?,
        )
        .join(default),
    };
    if !path.join(required_file).is_file() {
        return Err(format!(
            "{} is missing {required_file}. Set {variable} to the source checkout",
            path.display()
        ));
    }
    path.canonicalize()
        .map_err(|e| format!("opening {}: {e}", path.display()))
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
    fs::copy(src, dst)
        .map(|_| ())
        .map_err(|e| format!("copying {} to {}: {e}", src.display(), dst.display()))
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
