use std::env;
use std::fs;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::Command;
use crate::*;

const DISK_BYTES: u64 = 128 * 1024 * 1024;
const SECTOR_BYTES: u64 = 512;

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
        // A blank GPT area can be rebuilt without touching the ext2 partition,
        // which starts at PART_START. Anything else may be a damaged or
        // different partition table and needs investigation.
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

/// carry /Users from the existing image into `stage`, so a rebuild keeps what the VM wrote.
/// assets/disk supplies the defaults and anything the VM has wins over them. the VM must not be
/// running: two writers on one ext2 image corrupt it. delete the image to start from assets/disk
pub fn preserve_users(disk_img: &Path, stage: &Path) -> Result<(), String> {
    if !disk_img.exists() {
        return Ok(());
    }
    verify_disk_layout(disk_img)?;

    let previous = disk_img.with_extension("previous.img");
    let extracted = disk_img.with_extension("users");
    let result = extract_users(disk_img, &previous, &extracted, stage);
    let _ = fs::remove_file(&previous);
    let _ = remove_dir(&extracted);
    result
}

fn extract_users(disk_img: &Path, previous: &Path, extracted: &Path, stage: &Path) -> Result<(), String> {
    let mut dd = Command::new("dd");
    dd.arg(format!("if={}", disk_img.display()))
        .arg(format!("of={}", previous.display()))
        .args(["bs=512", &format!("skip={PART_START}"), &format!("count={PART_SECTORS}"), "status=none"]);
    run_cmd(dd, "copying the existing ext2 partition")?;

    // a VM killed mid-write can leave the filesystem inconsistent. repair what's safe to repair
    // on the copy, and refuse to rebuild over data e2fsck can't vouch for
    println!("[INFO] checking the existing ext2 partition");
    let status = Command::new("e2fsck")
        .args(["-p", "-f"])
        .arg(previous)
        .status()
        .map_err(|e| format!("failed to execute e2fsck: {e}"))?;
    // 0 is clean, 1 and 2 mean errors were corrected
    if !matches!(status.code(), Some(0..=2)) {
        return Err(format!(
            "e2fsck could not repair {} ({status}); refusing to rebuild over its /Users. \
             recover files with debugfs, or delete the image to start from assets/disk",
            disk_img.display()
        ));
    }

    remove_dir(extracted)?;
    create_dir(extracted)?;
    // fakeroot lets debugfs restore owners without root. the rebuild sets owners anyway
    let mut rdump = Command::new("fakeroot");
    rdump.args(["debugfs", "-R"]).arg(format!("rdump /Users \"{}\"", extracted.display())).arg(previous);
    run_cmd(rdump, "extracting /Users from the existing image")?;

    // debugfs exits 0 even when it fails, and every image xtask builds has /Users
    let users = extracted.join("Users");
    if !users.is_dir() {
        return Err(format!(
            "could not extract /Users from {}; refusing to rebuild over it. \
             delete the image to start from assets/disk",
            disk_img.display()
        ));
    }
    let mut cp = Command::new("cp");
    cp.args(["-a", "--remove-destination"]).arg(format!("{}/.", users.display())).arg(stage.join("Users"));
    run_cmd(cp, "merging the existing /Users over assets/disk")
}
