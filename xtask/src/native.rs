use crate::{TARGET_NAME, copy_file, create_dir, packages, run_cmd};
use std::{fs, path::Path, process::Command};
pub(crate) fn compile(root: &Path, names: &[String]) -> Result<(), String> {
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

    for name in names {
        cmd.arg("-p").arg(name);
    }
    run_cmd(cmd, "building native userland")
}

fn members(dir: &Path) -> Result<Vec<String>, String> {
    let mut names = Vec::new();
    for entry in fs::read_dir(dir).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        if entry.path().join("Cargo.toml").is_file() {
            names.push(
                entry
                    .file_name()
                    .into_string()
                    .map_err(|_| "non-UTF8 crate name")?,
            );
        }
    }
    names.sort();
    Ok(names)
}

pub(crate) fn build(root: &Path) -> Result<(), String> {
    let system = root.join("userland/system");
    let programs = root.join("userland/programs");
    let services = members(&system)?;
    let apps = members(&programs)?;
    let all: Vec<_> = services.iter().chain(&apps).cloned().collect();
    compile(root, &all)?;
    let release = root.join("target").join(TARGET_NAME).join("release");

    let staged = packages::RecipeStage::new(root, &system.join("package.toml"))?;
    let bin = staged.artifacts.join("bin");
    create_dir(&bin)?;
    for name in &services {
        copy_file(&release.join(name), &bin.join(name))?;
    }
    staged.finish(root, &system)?;

    for name in apps {
        let source = programs.join(&name);
        let staged = packages::RecipeStage::new(root, &source.join("package.toml"))?;
        create_dir(&staged.artifacts.join("bin"))?;
        copy_file(
            &release.join(&name),
            &staged.artifacts.join("bin").join(name),
        )?;
        staged.finish(root, &source)?;
    }
    Ok(())
}
