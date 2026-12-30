use crate::{create_dir, packages, remove_dir, run_cmd};
use std::fs;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Component, Path};
use std::process::Command;

const DISK_BYTES: u64 = 4 * 1024 * 1024 * 1024;
const SECTOR_BYTES: u64 = 512;
const PART_START: u64 = 2048;
const PART_SECTORS: u64 = DISK_BYTES / SECTOR_BYTES - PART_START - 33; // 33 sector backup gpt

fn read_at(file: &mut File, offset: u64, buf: &mut [u8]) -> Result<(), String> {
    file.seek(SeekFrom::Start(offset))
        .map_err(|e| e.to_string())?;
    file.read_exact(buf).map_err(|e| e.to_string())
}

fn verify_disk_layout(disk_img: &Path) -> Result<(), String> {
    let mut file = File::open(disk_img).map_err(|e| e.to_string())?;

    let mut header = [0u8; 512];
    read_at(&mut file, SECTOR_BYTES, &mut header)?;

    if &header[..8] != b"EFI PART" {
        return Err(format!("{} has no primary GPT header", disk_img.display()));
    }

    let current_lba = u64::from_le_bytes(header[24..32].try_into().unwrap());
    let entry_lba = u64::from_le_bytes(header[72..80].try_into().unwrap());
    let entry_count = u32::from_le_bytes(header[80..84].try_into().unwrap());
    let entry_size = u32::from_le_bytes(header[84..88].try_into().unwrap());

    if current_lba != 1 || entry_lba != 2 || entry_count != 128 || entry_size != 128 {
        return Err(format!(
            "{} has a GPT layout xtask does not recognize",
            disk_img.display()
        ));
    }

    let mut entry = [0u8; 128];
    read_at(&mut file, entry_lba * SECTOR_BYTES, &mut entry)?;

    let start = u64::from_le_bytes(entry[32..40].try_into().unwrap());
    let end = u64::from_le_bytes(entry[40..48].try_into().unwrap());
    let expected_end = PART_START + PART_SECTORS - 1;

    if start != PART_START || end != expected_end {
        return Err(format!(
            "{} partition 1 is {}..{}, expected {}..{}",
            disk_img.display(),
            start,
            end,
            PART_START,
            expected_end
        ));
    }

    let mut verify = Command::new("sgdisk");
    verify.arg("-v").arg(disk_img);
    run_cmd(verify, "verifying disk GPT")
}

pub fn ensure_disk_layout(disk_img: &Path) -> Result<(), String> {
    if !disk_img.exists() {
        let file = File::create(disk_img).map_err(|e| e.to_string())?;
        file.set_len(DISK_BYTES).map_err(|e| e.to_string())?;
    }

    let mut file = File::open(disk_img).map_err(|e| e.to_string())?;
    let actual_size = file.metadata().map_err(|e| e.to_string())?.len();

    if actual_size != DISK_BYTES {
        return Err(format!(
            "{} is {} bytes; expected {}",
            disk_img.display(),
            actual_size,
            DISK_BYTES
        ));
    }

    let mut primary_metadata = [0u8; 34 * 512];
    let mut backup_metadata = [0u8; 33 * 512];

    read_at(&mut file, 0, &mut primary_metadata)?;
    read_at(
        &mut file,
        DISK_BYTES - backup_metadata.len() as u64,
        &mut backup_metadata,
    )?;

    let has_primary_gpt = &primary_metadata[512..520] == b"EFI PART";

    if !has_primary_gpt {
        if primary_metadata.iter().any(|&byte| byte != 0)
            || backup_metadata.iter().any(|&byte| byte != 0)
        {
            return Err(format!(
                "{} has missing or damaged GPT metadata; refusing automatic repair",
                disk_img.display()
            ));
        }

        let end = PART_START + PART_SECTORS - 1;
        let mut partition = Command::new("sgdisk");
        partition
            .arg("-n")
            .arg(format!("1:{}:{}", PART_START, end))
            .args(["-t", "1:8300"])
            .arg(disk_img);
        run_cmd(partition, "creating disk GPT")?;
    }

    verify_disk_layout(disk_img)
}

pub fn pull_partition(disk_img: &Path, dest: &Path) -> Result<(), String> {
    if !disk_img.exists() {
        return Err(format!("{} doesn't exist", disk_img.display()));
    }
    verify_disk_layout(disk_img)?;
    let copy = disk_img.with_extension("pull.img");
    let result = pull_from_copy(disk_img, &copy, dest);
    let _ = fs::remove_file(&copy);
    result
}

fn pull_from_copy(disk_img: &Path, copy: &Path, dest: &Path) -> Result<(), String> {
    let mut dd = Command::new("dd");
    dd.arg(format!("if={}", disk_img.display()))
        .arg(format!("of={}", copy.display()))
        .args([
            "bs=4M",
            "iflag=skip_bytes,count_bytes",
            &format!("skip={}", PART_START * SECTOR_BYTES),
            &format!("count={}", PART_SECTORS * SECTOR_BYTES),
            "status=none",
        ]);
    run_cmd(dd, "copying the ext2 partition")?;

    // a VM killed mid-write can leave the filesystem inconsistent. repair what's safe to repair
    // on the copy, and refuse to rebuild over data e2fsck can't vouch for
    println!("[INFO] checking the ext2 partition");
    let status = Command::new("e2fsck")
        .args(["-p", "-f"])
        .arg(copy)
        .status()
        .map_err(|e| format!("failed to execute e2fsck: {e}"))?;
    // 0 is clean, 1 and 2 mean errors were corrected
    if !matches!(status.code(), Some(0..=2)) {
        return Err(format!(
            "e2fsck could not repair {} ({status}). recover files with debugfs, or delete the image and run cargo x reset",
            disk_img.display()
        ));
    }

    remove_dir(dest)?;
    create_dir(dest)?;
    // rdump of / writes the root's contents straight into dest. fakeroot lets it restore owners
    let mut rdump = Command::new("fakeroot");
    rdump
        .args(["debugfs", "-R"])
        .arg(format!("rdump / \"{}\"", dest.display()))
        .arg(copy);
    run_cmd(rdump, "extracting the root partition")?;

    // debugfs exits 0 even when it fails, and every seeded image has a package database
    if !dest.join("System/Packages").is_dir() {
        return Err(format!(
            "could not extract {}; refusing to rebuild over it",
            disk_img.display()
        ));
    }
    remove_dir(&dest.join("lost+found"))?;
    // rdump turns hard links into copies, and the guest can't link yet
    let relinked = libnyx::host::relink(dest).map_err(|e| e.to_string())?;
    println!("[INFO] restored {relinked} hard links");
    Ok(())
}

const DEV_USER_ROOT: &str = "Users/Dev";
const DEV_ROOT_OWNER: &str = "1000:1000";

fn stage_disk(root: &Path, stage: &Path) -> Result<(), String> {
    let assets = root.join("assets/disk");

    remove_dir(stage)?;
    create_dir(stage)?;

    let mut cp = Command::new("cp");
    cp.arg("-a")
        .arg(format!("{}/.", assets.display()))
        .arg(stage);
    run_cmd(cp, "mirroring assets/disk to staging tree")?;
    packages::seed(root, stage)?;

    fs::create_dir_all(stage.join("System/Logs"))
        .map_err(|err| format!("creating system logs directory: {err}"))?;
    let account_root = stage.join(DEV_USER_ROOT);
    for name in ["Home", "Config", "Temp"] {
        let path = account_root.join(name);
        fs::create_dir_all(&path)
            .map_err(|err| format!("creating staged directory {}: {err}", path.display()))?;
    }
    Ok(())
}

/// once the disk is seeded the VM owns it: carry everything over and replace only the repository
pub(crate) fn refresh_disk(root: &Path, stage: &Path, disk_img: &Path) -> Result<(), String> {
    if !disk_img.exists() {
        return reset_disk(root, stage, disk_img);
    }
    pull_partition(disk_img, stage)?;
    ensure_install_roots(stage)?;
    sync_repository(root, stage)?;
    update_disk_image(stage, disk_img)
}

/// like refresh_disk, but places a host file or tree in the pulled stage instead of the repository
pub(crate) fn push_files(
    stage: &Path,
    disk_img: &Path,
    source: &Path,
    guest: &Path,
) -> Result<(), String> {
    let relative = guest
        .strip_prefix("/")
        .map_err(|_| format!("{} must be an absolute guest path", guest.display()))?;
    if relative.as_os_str().is_empty()
        || relative
            .components()
            .any(|c| !matches!(c, Component::Normal(_)))
    {
        return Err(format!(
            "{} must name a path below / without . or ..",
            guest.display()
        ));
    }
    if !source.exists() {
        return Err(format!("{} doesn't exist", source.display()));
    }
    if !disk_img.exists() {
        return Err(format!(
            "{} doesn't exist; run cargo x reset first",
            disk_img.display()
        ));
    }

    pull_partition(disk_img, stage)?;
    let target = stage.join(relative);
    if let Some(parent) = target.parent() {
        create_dir(parent)?;
    }
    // -T makes target the copy itself (a directory merges into an existing one). the kernel
    // doesn't resolve symlinks, so copy what they point at
    let mut cp = Command::new("cp");
    cp.args(["-R", "-L", "-T", "--preserve=mode,timestamps"])
        .arg(source)
        .arg(&target);
    run_cmd(
        cp,
        &format!("copying {} to {}", source.display(), guest.display()),
    )?;
    update_disk_image(stage, disk_img)
}

pub(crate) fn reset_disk(root: &Path, stage: &Path, disk_img: &Path) -> Result<(), String> {
    stage_disk(root, stage)?;
    ensure_install_roots(stage)?;
    sync_repository(root, stage)?;
    update_disk_image(stage, disk_img)
}

fn sync_repository(root: &Path, stage: &Path) -> Result<(), String> {
    let dest = stage.join(&libnyx::index::REPOSITORY_DIR[1..]);
    remove_dir(&dest)?;
    create_dir(&dest)?;
    let mut cp = Command::new("cp");
    cp.arg("-a")
        .arg(packages::repo_dir(root).join("."))
        .arg(&dest);
    run_cmd(cp, "copying the repository onto the disk")
}

fn update_disk_image(stage: &Path, disk_img: &Path) -> Result<(), String> {
    let partition_img = disk_img.with_extension("partition.img");
    ensure_disk_layout(disk_img)?;

    File::create(&partition_img)
        .and_then(|f| f.set_len(PART_SECTORS * SECTOR_BYTES))
        .map_err(|e| format!("creating {}: {e}", partition_img.display()))?;

    let account_root = stage.join(DEV_USER_ROOT);
    fs::create_dir_all(account_root.join("Temp"))
        .map_err(|err| format!("creating account temporary directory: {err}"))?;
    fs::create_dir_all(stage.join("Temp"))
        .map_err(|err| format!("creating shared temporary directory: {err}"))?;
    let mke2fs_script = r#"
        chown -R 0:0 "$1"
        chmod 0755 "$1/Users"
        chmod 0777 "$1/Temp"
        chmod 0700 "$3" "$3/Home" "$3/Config" "$3/Temp"
        chown -hR -P "$4" "$3"
        mke2fs -q -F -t ext2 -b 4096 -d "$1" "$2"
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
            "bs=4M",
            "iflag=count_bytes",
            "oflag=seek_bytes",
            &format!("seek={}", PART_START * SECTOR_BYTES),
            &format!("count={}", PART_SECTORS * SECTOR_BYTES),
            "conv=notrunc",
        ]);
    let result = run_cmd(dd_splice, "splicing partition into disk image");
    let cleanup = fs::remove_file(&partition_img);
    result?;
    cleanup.map_err(|e| format!("removing {}: {e}", partition_img.display()))?;
    println!("[SUCCESS] {} updated.", disk_img.display());
    Ok(())
}

fn ensure_install_roots(stage: &Path) -> Result<(), String> {
    for dir in [
        "Programs",
        "System/Core",
        "System/Drivers",
        "System/POSIX/bin",
        "System/Libraries",
        "System/Headers",
        "System/Packages",
        "System/Registry",
    ] {
        create_dir(&stage.join(dir))?;
    }
    Ok(())
}

pub(crate) fn root_boot_record(disk_img: &Path, root_slot: u32) -> Result<[u8; 20], String> {
    let mut disk = File::open(disk_img)
        .map_err(|e| format!("opening {}: {e}", disk_img.display()))?;

    let mut header = [0u8; 512];
    read_at(&mut disk, 512, &mut header)?;
    if &header[..8] != b"EFI PART" {
        return Err(format!("{} has no primary GPT", disk_img.display()));
    }

    let table_lba = u64::from_le_bytes(header[72..80].try_into().unwrap());
    let count = u32::from_le_bytes(header[80..84].try_into().unwrap());
    let size = u32::from_le_bytes(header[84..88].try_into().unwrap());

    if root_slot == 0 || root_slot > count || size != 128 {
        return Err(format!("invalid root slot {root_slot} or GPT entry size {size}"));
    }

    let entry_offset = u64::from(root_slot - 1) * u64::from(size);
    let offset = table_lba.checked_mul(512)
        .and_then(|table| table.checked_add(entry_offset))
        .ok_or_else(|| String::from("GPT entry offset overflow"))?;

    let mut entry = [0u8; 128];
    read_at(&mut disk, offset, &mut entry)?;
    if entry[..16] == [0; 16] || entry[16..32] == [0; 16] {
        return Err(format!("GPT slot {root_slot} has no root partition GUID"));
    }

    let mut record = [0u8; 20];
    record[..4].copy_from_slice(b"VBR1");
    record[4..].copy_from_slice(&entry[16..32]);
    Ok(record)
}
