use crate::{USERLAND_TARGET, copy_file, create_dir, packages, remove_dir, run_cmd, userland_target};
use std::{fs, path::Path, process::Command};

/// Cargo treats std and the crates it is built from as never changing, so throw away what was built from older sources.
/// whatever depends on a removed crate gets rebuilt by Cargo itself
fn drop_stale_std(build: &Path) -> Result<(), String> {
    let entries = |dir: &Path| fs::read_dir(dir).into_iter().flatten().flatten().map(|entry| entry.path());
    for unit in entries(build).flat_map(|package| entries(&package)) {
        let Some(info) = entries(&unit.join("out")).find(|path| path.extension().is_some_and(|ext| ext == "d")) else { continue };
        let built = fs::metadata(&info).and_then(|info| info.modified()).map_err(|e| format!("{}: {e}", info.display()))?;
        let sources = fs::read_to_string(&info).map_err(|e| format!("reading {}: {e}", info.display()))?;
        // the workspace's own sources are relative, and Cargo does check those
        let changed = sources
            .lines()
            .filter_map(|line| line.strip_suffix(':'))
            .map(|path| path.replace("\\ ", " "))
            .filter(|path| Path::new(path).is_absolute())
            .find(|path| fs::metadata(path).and_then(|source| source.modified()).map_or(true, |modified| modified > built));
        if let Some(path) = changed {
            println!("[INFO] {path} changed, rebuilding what was built from it");
            remove_dir(&unit)?;
        }
    }
    Ok(())
}

pub(crate) fn compile(root: &Path, names: &[String]) -> Result<(), String> {
    // derive macros are built for the host
    drop_stale_std(&root.join("target/release/build"))?;
    drop_stale_std(&root.join("target").join(USERLAND_TARGET).join("release/build"))?;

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
