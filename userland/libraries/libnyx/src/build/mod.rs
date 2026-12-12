mod recipe;
use std::collections::{
    BTreeMap,
    BTreeSet,
};
use std::os::unix::fs::MetadataExt;
use std::path::Path;

use crate::archive::Writer;
use crate::host::DirRepo;
use crate::fs::RepoSource;
use crate::index::{
    INDEX_FILE,
    IndexEntry,
    render_index,
};
use crate::manifest::{
    FileEntry,
    MANIFEST_FORMAT,
    Manifest,
    PackageInfo,
    validate,
};
use crate::record::sha256_hex;
use crate::{
    Error,
    Result,
    elf,
};
use std::ffi::OsStr;
use std::fs;
use std::path::PathBuf;

use vconfig::manifest::parse_manifest;
pub use recipe::{Recipe, read_recipe};

const POSIX_BIN: &str = "System/POSIX/bin";

type HostResult<T> = std::result::Result<T, String>;

fn read(path: &Path) -> HostResult<Vec<u8>> { fs::read(path).map_err(|e| format!("reading {}: {e}", path.display())) }

fn read_text(path: &Path) -> HostResult<String> {
    fs::read_to_string(path).map_err(|e| format!("reading {}: {e}", path.display()))
}

fn write(path: &Path, bytes: &[u8]) -> HostResult<()> {
    fs::write(path, bytes).map_err(|e| format!("writing {}: {e}", path.display()))
}

fn create_dir(path: &Path) -> HostResult<()> {
    fs::create_dir_all(path).map_err(|e| format!("creating {}: {e}", path.display()))
}

fn is_link(path: &Path) -> HostResult<bool> {
    fs::symlink_metadata(path).map(|m| m.file_type().is_symlink()).map_err(|e| format!("inspecting {}: {e}", path.display()))
}

fn host_err(path: &Path, e: impl std::fmt::Display) -> Error { Error::io(&path.display().to_string(), e) }

/// every non-directory under `dir`, sorted, without following links
fn entries(dir: &Path) -> HostResult<Vec<PathBuf>> {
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

/// kernel doesn't resolve links yet
fn flatten_links(staged: &Path) -> HostResult<()> {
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
        if let Some(name) = &soname {
            vconfig::manifest::validate_component(name, "ELF SONAME").map_err(|e| format!("{}: {}", target.display(), Error::from(e)))?;
        }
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

fn export_posix(staged: &Path) -> HostResult<()> {
    let programs = staged.join("Programs");
    if !programs.is_dir() {
        return Ok(());
    }
    let mut bundles = Vec::new();
    for entry in fs::read_dir(&programs).map_err(|e| format!("reading {}: {e}", programs.display()))? {
        let path = entry.map_err(|e| format!("reading {}: {e}", programs.display()))?.path();
        if path.extension() == Some(OsStr::new("app")) && path.is_dir() {
            bundles.push(path);
        }
    }
    bundles.sort();

    let bin = staged.join(POSIX_BIN);
    for bundle in bundles {
        let manifest_path = bundle.join("manifest.toml");
        let manifest = parse_manifest(&read_text(&manifest_path)?, &manifest_path.display().to_string())
            .map_err(|e| crate::Error::from(e).to_string())?;
        let binaries: BTreeSet<&str> =
            manifest.entrypoints.values().filter(|entry| entry.posix).map(|entry| entry.binary.as_str()).collect();

        for binary in binaries {
            let target = bundle.join("bin").join(binary);
            let metadata = fs::symlink_metadata(&target)
                .map_err(|e| format!("{} exports {binary} to POSIX, but {}: {e}", manifest.application.id, target.display()))?;
            if !metadata.is_file() {
                return Err(format!("{} is not a regular file", target.display()));
            }
            let link = bin.join(binary);
            if fs::symlink_metadata(&link).is_ok() {
                return Err(format!("/{POSIX_BIN}/{binary} is staged twice in {}", manifest.application.id));
            }
            create_dir(&bin)?;
            fs::hard_link(&target, &link).map_err(|e| format!("linking {} to {}: {e}", link.display(), target.display()))?;
        }
    }
    Ok(())
}

fn walk(tree: &Path) -> Result<Vec<std::path::PathBuf>> {
    let mut out = Vec::new();
    let mut pending = vec![tree.to_path_buf()];
    while let Some(dir) = pending.pop() {
        for entry in std::fs::read_dir(&dir).map_err(|e| host_err(&dir, e))? {
            let path = entry.map_err(|e| host_err(&dir, e))?.path();
            if std::fs::symlink_metadata(&path).map_err(|e| host_err(&path, e))?.is_dir() {
                pending.push(path.clone());
            }
            out.push(path);
        }
    }
    out.sort();
    Ok(out)
}

pub fn scan(tree: &Path, mut info: PackageInfo) -> Result<Manifest> {
    validate(&info)?;
    let (mut dirs, mut files) = (Vec::new(), Vec::new());
    let (mut provides, mut requires) = (BTreeSet::new(), BTreeSet::new());
    let mut seen = BTreeMap::<(u64, u64), FileEntry>::new();

    for path in walk(tree)? {
        let relative = path.strip_prefix(tree).expect("walk stays under its root");
        let name = relative
            .to_str()
            .map(|p| format!("/{p}"))
            .ok_or_else(|| Error::Invalid(format!("{} is not UTF-8", path.display())))?;
        let meta = std::fs::symlink_metadata(&path).map_err(|e| host_err(&path, e))?;
        if meta.is_dir() {
            dirs.push(name);
            continue;
        }
        if !meta.is_file() {
            return Err(Error::Invalid(format!("{name} in {} isn't a regular file", info.id)));
        }
        let key = (meta.dev(), meta.ino());
        if meta.nlink() > 1
            && let Some(first) = seen.get(&key)
        {
            files.push(FileEntry { path: name, link: Some(first.path.clone()), ..first.clone() });
            continue;
        }
        let bytes = std::fs::read(&path).map_err(|e| host_err(&path, e))?;
        if let Some(dynamic) = elf::dynamic(&bytes).map_err(|e| Error::Invalid(format!("{name}: {e}")))? {
            provides.extend(dynamic.soname);
            requires.extend(dynamic.needed);
        }
        let entry = FileEntry { path: name, size: bytes.len() as u64, sha256: sha256_hex(&bytes), link: None };
        if meta.nlink() > 1 {
            seen.insert(key, entry.clone());
        }
        files.push(entry);
    }

    provides.extend(info.provides.drain(..));
    requires.extend(info.requires.drain(..));
    info.requires = requires.difference(&provides).cloned().collect();
    info.provides = provides.into_iter().collect();
    Ok(Manifest { format: MANIFEST_FORMAT, dirs, package: info, files })
}

pub fn pack(tree: &Path, manifest: &Manifest) -> Result<Vec<u8>> {
    let mut writer = Writer::new(manifest)?;
    for dir in &manifest.dirs {
        writer.dir(dir)?;
    }
    for file in manifest.files.iter().filter(|f| f.link.is_none()) {
        let path = tree.join(&file.path[1..]);
        writer.file(&file.path, &std::fs::read(&path).map_err(|e| host_err(&path, e))?)?;
    }
    for file in &manifest.files {
        if let Some(target) = &file.link {
            writer.link(&file.path, target)?;
        }
    }
    Ok(writer.finish())
}

pub fn publish(repo: &Path, manifest: &Manifest, archive: &[u8]) -> Result<()> {
    std::fs::create_dir_all(repo).map_err(|e| host_err(repo, e))?;
    let mut index = DirRepo { dir: repo.into() }.index()?;
    let file = manifest.package.file_name();
    std::fs::write(repo.join(&file), archive).map_err(|e| host_err(repo, e))?;

    let entry = IndexEntry { file: file.clone(), size: archive.len() as u64, sha256: sha256_hex(archive), package: manifest.package.clone() };
    if let Some(old) = index.upsert(entry) && old.file != file {
        let _ = std::fs::remove_file(repo.join(old.file));
    }
    let staged = repo.join(format!("{INDEX_FILE}.nyx-new"));
    std::fs::write(&staged, render_index(&index)?).map_err(|e| host_err(&staged, e))?;
    std::fs::rename(&staged, repo.join(INDEX_FILE)).map_err(|e| host_err(repo, e))
}

/// a DESTDIR to a published package
pub fn build(tree: &Path, info: PackageInfo, repo: &Path) -> Result<Manifest> {
    flatten_links(tree).map_err(Error::Invalid)?;
    let manifest = scan(tree, info)?;
    publish(repo, &manifest, &pack(tree, &manifest)?)?;
    Ok(manifest)
}
