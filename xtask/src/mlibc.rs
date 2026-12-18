use crate::{
    TARGET_NAME, abi, checkout, copy_file, create_dir,
    packages::{self, sysroot},
    run_cmd,
};
use std::{fs, path::Path, process::Command};
use libnyx::manifest::PackageInfo;
pub(crate) const VESPERTINE_MLIBC_DIR: &str = "projects/vespertine/mlibc";

const LIBVESPERTINE_HEADERS: &[&str] = &["vespertine.h"];

fn meta(id: &str, name: &str, version: String) -> PackageInfo {
    PackageInfo::new(id, name, version)
}

pub(crate) fn build_libvespertine(root: &Path) -> Result<(), String> {
    abi::sync(root, false)?;
    let target_dir = root.join("target/ports/libvespertine");
    let mut cargo = Command::new("cargo");
    cargo
        .current_dir(root)
        .env_remove("CARGO_ENCODED_RUSTFLAGS")
        .env("RUSTFLAGS", "-C relocation-model=pic")
        .args([
            "build",
            "--release",
            "--target",
            TARGET_NAME,
            "-p",
            "libvespertine",
        ])
        .arg("--target-dir")
        .arg(&target_dir);
    run_cmd(cargo, "building libvespertine")?;

    let archive = target_dir.join(TARGET_NAME).join("release/libvespertine.a");
    let include = root.join("lib/libvespertine/include/vespertine");

    let staged = packages::stage(
        root,
        &meta(
            "core.vespertine.libvespertine",
            "libvespertine",
            packages::git_revision(root),
        ),
    )?;
    let libraries = staged.join("System/Libraries");
    let headers = staged.join("System/Headers/vespertine");
    create_dir(&libraries)?;
    create_dir(&headers)?;
    copy_file(&archive, &libraries.join("libvespertine.a"))?;
    for name in LIBVESPERTINE_HEADERS {
        copy_file(&include.join(name), &headers.join(name))?;
    }
    packages::finish(root, &staged)
}

pub(crate) fn build_mlibc(root: &Path) -> Result<(), String> {
    build_libvespertine(root)?;
    let source = checkout("VESPERTINE_MLIBC_DIR", VESPERTINE_MLIBC_DIR, "meson.build")?;
    let build = root.join("target/ports/mlibc");
    let sysroot = sysroot(root);
    let sysroot_option = format!("-Dvespertine_sysroot={}", sysroot.display());

    if !build.join("build.ninja").is_file() {
        create_dir(build.parent().expect("mlibc build directory has a parent"))?;
        let mut meson = Command::new("meson");
        meson
            .arg("setup")
            .arg(&build)
            .arg(&source)
            .arg("--cross-file")
            .arg(root.join("xtask/vespertine.cross.ini"))
            .args([
                "--prefix=/System",
                "--includedir=Headers",
                "--libdir=Libraries",
                "-Dlibgcc_dependency=false",
                "-Ddefault_library=shared",
                "-Ddefault_library_paths=/System/Libraries",
            ]);
        meson.arg(&sysroot_option);
        run_cmd(meson, "configuring mlibc")?;
    } else {
        let configured_source = fs::read_to_string(build.join("meson-info/meson-info.json"))
            .map_err(|e| format!("reading mlibc build information: {e}"))?;
        let source_marker = format!("\"source\": \"{}\"", source.display());
        if !configured_source.contains(&source_marker) {
            return Err(format!(
                "{} was configured for another mlibc checkout. Clear that build directory before switching to {}",
                build.display(),
                source.display(),
            ));
        }
        // older build directories still point the sysroot option at assets/disk
        let options = fs::read_to_string(build.join("meson-info/intro-buildoptions.json"))
            .map_err(|e| format!("reading mlibc build options: {e}"))?;
        if !options.contains(&format!("\"{}\"", sysroot.display())) {
            let mut meson = Command::new("meson");
            meson.arg("configure").arg(&build).arg(&sysroot_option);
            run_cmd(meson, "pointing mlibc at the sysroot")?;
        }
    }

    let staged = packages::stage(
        root,
        &meta(
            "ports.managarm.mlibc",
            "mlibc",
            packages::git_revision(&source),
        ),
    )?;
    let mut ninja = Command::new("ninja");
    ninja
        .arg("-C")
        .arg(&build)
        .arg("install")
        .env("DESTDIR", &staged);
    run_cmd(ninja, "building and installing mlibc")?;
    packages::finish(root, &staged)
}
