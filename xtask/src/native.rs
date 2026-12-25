use crate::{USERLAND_TARGET, copy_file, create_dir, packages, run_cmd, userland_target};
use std::{fs, path::Path, process::Command};

pub(crate) fn compile(root: &Path, names: &[String]) -> Result<(), String> {
    let mut cmd = Command::new("cargo");
    cmd.current_dir(root)
        // native programs link the Vespertine std fork
        .env("RUSTUP_TOOLCHAIN", "vespertine")
        .env("RUSTFLAGS", format!("-C link-arg=-T{}", root.join("scripts/userland.ld").display()))
        .args(["build", "--release"]);
    userland_target(root, &mut cmd, "std,panic_abort");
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
    let drivers = root.join("userland/drivers");
    let services = members(&system)?;
    let apps = members(&programs)?;
    let driver_crates = members(&drivers)?;
    let all: Vec<_> = services.iter().chain(&apps).chain(&driver_crates).cloned().collect();
    compile(root, &all)?;
    let release = root.join("target").join(USERLAND_TARGET).join("release");

    let staged = packages::RecipeStage::new(root, &system.join("package.toml"))?;
    let bin = staged.artifacts.join("bin");
    create_dir(&bin)?;
    for name in &services {
        copy_file(&release.join(name), &bin.join(name))?;
    }
    staged.finish(root, &system)?;

    let staged = packages::RecipeStage::new(root, &drivers.join("package.toml"))?;
    let bin = staged.artifacts.join("bin");
    create_dir(&bin)?;
    for name in &driver_crates {
        copy_file(&release.join(name), &bin.join(name))?;
    }
    staged.finish(root, &drivers)?;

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
