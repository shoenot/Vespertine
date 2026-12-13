use std::ffi::OsStr;
use std::fs;
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::process::Command;

use libnyx::host::{DirRepo, install_into};
use libnyx::manifest::{PackageInfo, validate};
use libnyx::record::Reason;
use libnyx::{Datetime, build};

use crate::{create_dir, remove_dir, run_cmd};

pub(crate) fn sysroot(root: &Path) -> PathBuf {
    root.join("target/sysroot")
}

fn packages_dir(root: &Path) -> PathBuf {
    root.join("target/packages")
}

pub(crate) fn repo_dir(root: &Path) -> PathBuf {
    root.join("target/repo")
}

fn read_text(path: &Path) -> Result<String, String> {
    fs::read_to_string(path).map_err(|e| format!("reading {}: {e}", path.display()))
}

pub(crate) struct RecipeStage {
    pub artifacts: PathBuf,
    staged: Staged,
    recipe: build::Recipe,
}

impl RecipeStage {
    pub fn new(root: &Path, path: &Path) -> Result<Self, String> {
        let mut recipe = build::read_recipe(path).map_err(|e| e.to_string())?;
        if recipe.package.version == "@git" {
            recipe.package.version = git_revision(path.parent().unwrap());
        }
        let staged = stage(root, &recipe.package)?;

        let artifacts = root.join("target/artifacts").join(&recipe.package.id);
        remove_dir(&artifacts)?;
        create_dir(&artifacts)?;

        Ok(Self {
            artifacts,
            staged,
            recipe,
        })
    }

    pub fn finish(self, root: &Path, source: &Path) -> Result<(), String> {
        self.recipe
            .assemble(source, &self.artifacts, &self.staged)
            .map_err(|e| format!("assembling {}: {e}", self.recipe.package.id))?;

        finish(root, &self.staged)
    }
}

pub(crate) fn git_revision(dir: &Path) -> String {
    Command::new("git")
        .current_dir(dir)
        .args(["rev-parse", "--short", "HEAD"])
        .output()
        .ok()
        .filter(|output| output.status.success())
        .and_then(|output| String::from_utf8(output.stdout).ok())
        .map(|revision| format!("git.{}", revision.trim()))
        .unwrap_or_else(|| "unknown".into())
}

/// an empty staging root for one package. recipes install into it as if it were /
pub(crate) struct Staged {
    root: PathBuf,
    info: PackageInfo,
}

impl Deref for Staged {
    type Target = Path;

    fn deref(&self) -> &Path {
        &self.root
    }
}

impl AsRef<OsStr> for Staged {
    fn as_ref(&self) -> &OsStr {
        self.root.as_os_str()
    }
}

pub(crate) fn stage(root: &Path, info: &PackageInfo) -> Result<Staged, String> {
    validate(info).map_err(|e| e.to_string())?;
    let dir = packages_dir(root).join(&info.id);
    remove_dir(&dir)?;
    create_dir(&dir)?;
    Ok(Staged {
        root: dir,
        info: info.clone(),
    })
}

pub(crate) fn finish(root: &Path, staged: &Staged) -> Result<(), String> {
    build::build(staged, staged.info.clone(), &repo_dir(root))
        .map_err(|e| format!("packaging {}: {e}", staged.info.id))?;
    let sysroot = sysroot(root);
    for part in ["System/Headers", "System/Libraries"] {
        let from = staged.join(part);
        if !from.is_dir() {
            continue;
        }
        let to = sysroot.join(part);
        create_dir(&to)?;
        let mut cp = Command::new("cp");
        cp.args(["-a", "--remove-destination"]).arg(format!("{}/.", from.display())).arg(&to);
        run_cmd(cp, &format!("adding {} to the sysroot", from.display()))?;
    }
    Ok(())
}

fn utc_now() -> Result<Datetime, String> {
    let output = Command::new("date")
        .args(["-u", "+%Y-%m-%dT%H:%M:%SZ"])
        .output()
        .map_err(|e| format!("running date: {e}"))?;
    let text = String::from_utf8(output.stdout)
        .map_err(|_| "date printed non-UTF-8 output".to_string())?;
    text.trim()
        .parse::<Datetime>()
        .map_err(|e| format!("parsing the build time: {e}"))
}

pub(crate) fn seed(root: &Path, image: &Path) -> Result<(), String> {
    let repo = DirRepo {
        dir: repo_dir(root),
    };
    let base = read_text(&root.join("assets/base-packages.txt"))?;
    let ids: Vec<_> = base
        .lines()
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .collect();
    install_into(image, &repo, &ids, Reason::Base, &utc_now()?)
        .map_err(|e| format!("seeding {}: {e}", image.display()))?;
    println!("[INFO] installed {} packages", ids.len());
    Ok(())
}
