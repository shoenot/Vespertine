use std::collections::{
    BTreeMap,
    BTreeSet,
};
use std::ffi::OsStr;
use std::fs;
use std::path::{
    Path,
    PathBuf,
};
use std::process::Command;

use vconfig::ConfigError;
use vconfig::manifest::parse_manifest;
use vpackage::record::{
    self,
    FileEntry,
    PackageMeta,
    PackageRecord,
    PackageSource,
    RECORD_VERSION,
};
use vpackage::{
    Datetime,
    elf,
    registry,
};

use crate::{
    create_dir,
    remove_dir,
    run_cmd,
};

pub(crate) fn sysroot(root: &Path) -> PathBuf { root.join("target/sysroot") }

fn packages_dir(root: &Path) -> PathBuf { root.join("target/packages") }

fn config(error: ConfigError) -> String {
    match error {
        ConfigError::Invalid(message) | ConfigError::Parse(message) | ConfigError::NotFound(message) => message,
    }
}

fn read(path: &Path) -> Result<Vec<u8>, String> { fs::read(path).map_err(|e| format!("reading {}: {e}", path.display())) }

fn read_text(path: &Path) -> Result<String, String> {
    fs::read_to_string(path).map_err(|e| format!("reading {}: {e}", path.display()))
}

fn write(path: &Path, bytes: &[u8]) -> Result<(), String> {
    fs::write(path, bytes).map_err(|e| format!("writing {}: {e}", path.display()))
}

fn is_link(path: &Path) -> Result<bool, String> {
    fs::symlink_metadata(path).map(|m| m.file_type().is_symlink()).map_err(|e| format!("inspecting {}: {e}", path.display()))
}

/// every non-directory under `dir`, sorted, without following links
fn entries(dir: &Path) -> Result<Vec<PathBuf>, String> {
    let mut out = Vec::new();
    let mut pending = vec![dir.to_path_buf()];
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(&dir).map_err(|e| format!("reading {}: {e}", dir.display()))? {
            let path = entry.map_err(|e| format!("reading {}: {e}", dir.display()))?.path();
            if fs::symlink_metadata(&path).map_err(|e| format!("inspecting {}: {e}", path.display()))?.is_dir() {
                pending.push(path);
            } else {
                out.push(path);
            }
        }
    }
    out.sort();
    Ok(out)
}

pub(crate) fn read_source(path: &Path) -> Result<PackageMeta, String> {
    record::parse_source(&read_text(path)?, &path.display().to_string()).map(|source| source.package).map_err(config)
}

pub(crate) fn meta_from_manifest(path: &Path) -> Result<PackageMeta, String> {
    let app = parse_manifest(&read_text(path)?, &path.display().to_string()).map_err(config)?.application;
    Ok(PackageMeta { id: app.id, version: app.version.unwrap_or_else(|| "0".into()), name: Some(app.name) })
}

pub(crate) fn git_revision(dir: &Path) -> String {
    Command::new("git")
        .current_dir(dir)
        .args(["rev-parse", "--short", "HEAD"])
        .output()
        .ok()
        .filter(|output| output.status.success())
        .and_then(|output| String::from_utf8(output.stdout).ok())
        .map(|revision| format!("git-{}", revision.trim()))
        .unwrap_or_else(|| "unknown".into())
}

/// an empty staging root for one package. recipes install into it as if it were /
pub(crate) fn stage(root: &Path, meta: &PackageMeta) -> Result<PathBuf, String> {
    record::validate_meta(meta).map_err(config)?;
    let dir = packages_dir(root).join(&meta.id);
    remove_dir(&dir)?;
    create_dir(&dir.join("root"))?;
    let text = record::render_source(&PackageSource { package: meta.clone() }).map_err(config)?;
    write(&dir.join("pending.toml"), text.as_bytes())?;
    Ok(dir.join("root"))
}

/// make a staged tree installable, then expose its headers and libraries to later builds
pub(crate) fn finish(root: &Path, staged: &Path) -> Result<(), String> {
    flatten_links(staged)?;
    let sysroot = sysroot(root);
    for part in ["System/Headers", "System/Libraries"] {
        let from = staged.join(part);
        if !from.is_dir() {
            continue;
        }
        let to = sysroot.join(part);
        create_dir(&to)?;
        let mut cp = Command::new("cp");
        cp.arg("-a").arg(format!("{}/.", from.display())).arg(&to);
        run_cmd(cp, &format!("adding {} to the sysroot", from.display()))?;
    }
    let dir = staged.parent().expect("staging roots live in a package directory");
    fs::rename(dir.join("pending.toml"), dir.join("package.toml")).map_err(|e| format!("finishing {}: {e}", dir.display()));
    Ok(())
}

/// the kernel doesn't resolve links, so staged trees hold only regular files. a shared library
/// moves to its soname, its development name becomes a linker script naming that soname, and
/// any other link becomes a copy
fn flatten_links(staged: &Path) -> Result<(), String> {
    let base = fs::canonicalize(staged).map_err(|e| format!("resolving {}: {e}", staged.display()))?;
    let mut resolved = Vec::new();
    for link in entries(staged)? {
        if !is_link(&link)? {
            continue;
        }
        let target = fs::canonicalize(&link).map_err(|e| format!("resolving {}: {e}", link.display()))?;
        if !target.starts_with(&base) {
            return Err(format!("{} points outside its package", link.display()));
        }
        let soname = elf::dynamic(&read(&target)?).map_err(|e| format!("{}: {e}", target.display()))?.and_then(|d| d.soname);
        resolved.push((link, target, soname));
    }

    for (link, _, _) in &resolved {
        fs::remove_file(link).map_err(|e| format!("removing {}: {e}", link.display()))?;
    }
    for (_, target, soname) in &resolved {
        let Some(soname) = soname else { continue };
        let dest = target.with_file_name(soname);
        if target.exists() && *target != dest {
            fs::rename(target, &dest).map_err(|e| format!("moving {} to its soname: {e}", target.display()))?;
        }
    }
    for (link, target, soname) in &resolved {
        match soname {
            Some(soname) if link.file_name() == Some(OsStr::new(soname)) => {},
            Some(soname) => write(link, format!("INPUT({soname})\n").as_bytes())?,
            None => {
                fs::copy(target, link).map_err(|e| format!("copying {} to {}: {e}", target.display(), link.display()))?;
            },
        }
    }
    Ok(())
}

fn utc_now() -> Result<Datetime, String> {
    let output = Command::new("date").args(["-u", "+%Y-%m-%dT%H:%M:%SZ"]).output().map_err(|e| format!("running date: {e}"))?;
    let text = String::from_utf8(output.stdout).map_err(|_| "date printed non-UTF-8 output".to_string())?;
    text.trim().parse::<Datetime>().map_err(|e| format!("parsing the build time: {e}"))
}

/// install every staged package into the image tree and record what each one put where
pub(crate) fn install(root: &Path, image: &Path) -> Result<(), String> {
    let now = utc_now()?;
    let mut owners = BTreeMap::<String, String>::new();
    let mut providers = BTreeMap::<String, String>::new();
    let mut records = Vec::new();

    let packages = packages_dir(root);
    let mut dirs = Vec::new();
    if packages.is_dir() {
        for entry in fs::read_dir(&packages).map_err(|e| format!("reading {}: {e}", packages.display()))? {
            dirs.push(entry.map_err(|e| format!("reading {}: {e}", packages.display()))?.path());
        }
    }
    dirs.sort();

    for dir in dirs {
        let source = dir.join("package.toml");
        if !source.is_file() {
            println!("[WARN] skipping {}: its last build didn't finish", dir.display());
            continue;
        }
        let meta = read_source(&source)?;
        let meta = read_source(&dir.join("package.toml"))?;
        let staged = dir.join("root");
        let (mut provides, mut requires, mut files) = (BTreeSet::new(), BTreeSet::new(), Vec::new());

        for file in entries(&staged)? {
            let relative = file.strip_prefix(&staged).expect("entries stay under their root");
            let path = relative.to_str().map(|p| format!("/{p}")).ok_or_else(|| format!("{} is not UTF-8", file.display()))?;
            if is_link(&file)? {
                return Err(format!("{path} in {} is a link; stage packages through finish()", meta.id));
            }
            if let Some(owner) = owners.insert(path.clone(), meta.id.clone()) {
                return Err(format!("{path} is installed by both {owner} and {}", meta.id));
            }
            let dest = image.join(relative);
            if dest.exists() {
                return Err(format!("{path} from {} is also in assets/disk; remove it there", meta.id));
            }

            let bytes = read(&file)?;
            if let Some(dynamic) = elf::dynamic(&bytes).map_err(|e| format!("{path}: {e}"))? {
                provides.extend(dynamic.soname);
                requires.extend(dynamic.needed);
            }
            files.push(FileEntry { path, size: bytes.len() as u64, sha256: record::sha256_hex(&bytes) });

            create_dir(dest.parent().expect("package files have a parent"))?;
            fs::copy(&file, &dest).map_err(|e| format!("installing {}: {e}", dest.display()))?;
        }

        for soname in &provides {
            if let Some(other) = providers.insert(soname.clone(), meta.id.clone()) {
                return Err(format!("{soname} is provided by both {other} and {}", meta.id));
            }
        }
        let requires = requires.difference(&provides).cloned().collect();
        records.push(PackageRecord {
            version: RECORD_VERSION,
            installed_ts: now.clone(),
            updated_ts: now.clone(),
            provides: provides.into_iter().collect(),
            requires,
            package: meta,
            files,
        });
    }

    for record in &records {
        for soname in &record.requires {
            if !providers.contains_key(soname) {
                return Err(format!("{} needs {soname}, which no package provides", record.package.id));
            }
        }
    }

    let db = image.join(&record::PACKAGES_DIR[1..]);
    remove_dir(&db)?;
    create_dir(&db)?;
    for record in &records {
        let text = record::render_record(record).map_err(config)?;
        write(&db.join(format!("{}.toml", record.package.id)), text.as_bytes())?;
    }
    println!("[INFO] installed {} packages", records.len());
    write_registry(image, &records)
}

fn write_registry(image: &Path, records: &[PackageRecord]) -> Result<(), String> {
    let apps = image.join(&registry::REGISTRY_APPS[1..]);
    remove_dir(&apps)?;
    create_dir(&apps)?;

    let mut ids = Vec::new();
    let mut commands = BTreeMap::<String, String>::new();
    for record in records {
        for file in &record.files {
            let Some(bundle) = registry::bundle_of(&file.path) else { continue };
            let manifest = parse_manifest(&read_text(&image.join(&file.path[1..]))?, &file.path).map_err(config)?;
            let id = manifest.application.id.clone();
            for command in registry::commands(&manifest).into_keys() {
                if let Some(other) = commands.insert(command.into(), id.clone()) {
                    return Err(format!("command {command} is claimed by both {other} and {id}"));
                }
            }
            let text = registry::render_entry(bundle, &manifest, record).map_err(config)?;
            write(&apps.join(format!("{id}.toml")), text.as_bytes())?;
            ids.push(id);
        }
    }
    let index = registry::render_index(&ids).map_err(config)?;
    write(&image.join(&registry::REGISTRY_INDEX[1..]), index.as_bytes())
}
