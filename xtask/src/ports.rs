use std::path::{
    Path,
    PathBuf,
};
use std::process::Command;
use std::{
    env,
    fs,
};

use vpackage::record::PackageMeta;

use crate::packages::{
    self,
    sysroot,
};
use crate::{
    TARGET_NAME,
    copy_file,
    create_dir,
    remove_dir,
    run_cmd,
};

// Source checkout defaults. Relative paths are resolved from the home directory.
const VESPERTINE_PORTS_DIR: &str = "projects/vespertine/ports";
const VESPERTINE_MLIBC_DIR: &str = "projects/vespertine/mlibc";

const LIBVESPERTINE_HEADERS: &[&str] = &["system.h", "service.h", "pipeline.h"];

/// ports that install libraries rather than a launchable bundle, built before the apps
const LIBRARY_PORTS: &[&str] = &["ncurses"];

struct Toolchain {
    base: PathBuf,
    clang: PathBuf,
    cc: PathBuf,
    sysroot: PathBuf,
}

impl Toolchain {
    fn env(&self, command: &mut Command) {
        command
            .env("VESPERTINE_CLANG_CONFIG", &self.clang)
            .env("VESPERTINE_BASE_CONFIG", &self.base)
            .env("VESPERTINE_CC", &self.cc)
            .env("VESPERTINE_SYSTEM_LIBS", self.sysroot.join("System/Libraries"));
    }
}

fn meta(id: &str, name: &str, version: String) -> PackageMeta {
    PackageMeta { id: id.into(), version, name: Some(name.into()) }
}

pub(crate) fn build_libvespertine(root: &Path) -> Result<(), String> {
    let target_dir = root.join("target/ports/libvespertine");
    let mut cargo = Command::new("cargo");
    cargo.current_dir(root)
        .env_remove("CARGO_ENCODED_RUSTFLAGS")
        .env("RUSTFLAGS", "-C relocation-model=pic")
        .args(["build", "--release", "--target", TARGET_NAME, "-p", "libvespertine"])
        .arg("--target-dir")
        .arg(&target_dir);
    run_cmd(cargo, "building libvespertine")?;

    let archive = target_dir.join(TARGET_NAME).join("release/libvespertine.a");
    let include = root.join("lib/libvespertine/include/vespertine");

    let staged = packages::stage(root, &meta("core.vespertine.libvespertine", "libvespertine", packages::git_revision(root)))?;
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
        meson.arg("setup").arg(&build).arg(&source).arg("--cross-file").arg(root.join("xtask/vespertine.cross.ini")).args([
            "--prefix=/System",
            "--includedir=Headers",
            "--libdir=Libraries",
            "-Dlibgcc_dependency=false",
            "-Ddefault_library=shared",
        ]);
        meson.arg(&sysroot_option);
        run_cmd(meson, "configuring mlibc")?;
    } else {
        // Meson build directories remember their source checkout.
        let configured_source =
            fs::read_to_string(build.join("meson-info/meson-info.json")).map_err(|e| format!("reading mlibc build information: {e}"))?;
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

    let staged = packages::stage(root, &meta("ports.managarm.mlibc", "mlibc", packages::git_revision(&source)))?;
    let mut ninja = Command::new("ninja");
    ninja.arg("-C").arg(&build).arg("install").env("DESTDIR", &staged);
    run_cmd(ninja, "building and installing mlibc")?;
    packages::finish(root, &staged)
}

pub(crate) fn build_ports(root: &Path) -> Result<(), String> {
    let ports = checkout("VESPERTINE_PORTS_DIR", VESPERTINE_PORTS_DIR, "recipes/application.mk")?;
    let apps = port_apps(&ports)?;
    // the sysroot is rebuilt from the packages staged below
    remove_dir(&sysroot(root))?;
    build_mlibc(root)?;

    let work = root.join("target/ports");
    let sources = work.join("sources");
    remove_dir(&sources)?;
    create_dir(&sources)?;
    copy_port_source(&ports.join("recipes"), &sources)?;

    let toolchain = work.join("toolchain");
    let tools = Toolchain {
        base: toolchain.join("x86_64-vespertine-base.cfg"),
        clang: toolchain.join("x86_64-vespertine.cfg"),
        cc: ports.join("vespertine-cc"),
        sysroot: sysroot(root),
    };
    configure_clang(&ports, &toolchain, &tools.sysroot)?;

    build_zlib(root, &ports, &sources, &tools)?;

    for library in LIBRARY_PORTS {
        let dir = ports.join(library);
        let staged = packages::stage(root, &packages::read_source(&dir.join("package.toml"))?)?;
        let mut make = port_make(&dir, "install", &tools, &staged);
        make.arg(format!("BUILD={}", work.join(format!("{library}-build")).display()));
        run_cmd(make, &format!("building {library}"))?;
        packages::finish(root, &staged)?;
    }

    for app in apps {
        let name = app.file_name().expect("port app path has a name");
        let staged = packages::stage(root, &packages::meta_from_manifest(&app.join("manifest.toml"))?)?;
        let make = if name == "nano" {
            let mut make = port_make(&app, "package", &tools, &staged);
            make.arg(format!("BUILD={}", work.join("nano-build").display()));
            make
        } else {
            copy_port_source(&app, &sources)?;
            let mut make = port_make(&sources.join(name), "package", &tools, &staged);
            // The checkout may contain binaries and objects from a previous toolchain.
            make.arg("-B");
            make
        };
        run_cmd(make, &format!("packaging port {}", app.display()))?;
        packages::finish(root, &staged)?;
    }
    Ok(())
}

fn checkout(variable: &str, default: &str, required_file: &str) -> Result<PathBuf, String> {
    let path = match env::var_os(variable) {
        Some(path) => PathBuf::from(path),
        None if Path::new(default).is_absolute() => PathBuf::from(default),
        None => PathBuf::from(env::var_os("HOME").ok_or_else(|| format!("set {variable} to the source checkout"))?).join(default),
    };
    if !path.join(required_file).is_file() {
        return Err(format!("{} is missing {required_file}. Set {variable} to the source checkout", path.display()));
    }
    path.canonicalize().map_err(|e| format!("opening {}: {e}", path.display()))
}

fn port_apps(ports: &Path) -> Result<Vec<PathBuf>, String> {
    let mut apps = Vec::new();
    let entries = fs::read_dir(ports).map_err(|e| format!("reading {}: {e}", ports.display()))?;
    for entry in entries {
        let path = entry.map_err(|e| format!("reading {}: {e}", ports.display()))?.path();
        let library = path.file_name().is_some_and(|name| LIBRARY_PORTS.iter().any(|library| name == *library));
        if !library && path.join("vespertine.mk").is_file() {
            apps.push(path);
        }
    }
    apps.sort();
    Ok(apps)
}

fn configure_clang(ports: &Path, toolchain: &Path, sysroot: &Path) -> Result<(), String> {
    create_dir(toolchain)?;
    let sysroot = sysroot.to_str().ok_or("sysroot path must be UTF-8")?;
    let sysroot = sysroot.replace('\\', "\\\\").replace('"', "\\\"");
    for name in ["x86_64-vespertine-base.cfg", "x86_64-vespertine.cfg"] {
        let template = ports.join(name);
        let config = fs::read_to_string(&template).map_err(|e| format!("reading {}: {e}", template.display()))?;
        let config = config.replace("<CFGDIR>/../assets/disk", &sysroot);
        let output = toolchain.join(name);
        if fs::read_to_string(&output).ok().as_deref() != Some(config.as_str()) {
            fs::write(&output, config).map_err(|e| format!("writing {}: {e}", output.display()))?;
        }
    }
    Ok(())
}

fn port_make(dir: &Path, target: &str, tools: &Toolchain, staged: &Path) -> Command {
    let mut make = Command::new("make");
    make.current_dir(dir)
        .args(["-rR", "-f", "vespertine.mk", target])
        .arg(format!("SYSROOT={}", tools.sysroot.display()))
        .arg(format!("DESTDIR={}", staged.display()))
        .arg(format!("CLANG_CONFIG={}", tools.clang.display()));
    tools.env(&mut make);
    make
}

fn build_zlib(root: &Path, ports: &Path, sources: &Path, tools: &Toolchain) -> Result<(), String> {
    let source = ports.join("zlib");
    if !source.join("zlib.h").is_file() {
        let mut git = Command::new("git");
        git.current_dir(ports).args(["submodule", "update", "--init", "--", "zlib"]);
        run_cmd(git, "initializing pinned zlib source")?;
    }
    copy_port_source(&source, sources)?;

    let staged = packages::stage(root, &packages::read_source(&ports.join("recipes/zlib.toml"))?)?;
    let mut make = Command::new("make");
    make.current_dir(sources.join("zlib"))
        .args(["-rR", "-B", "-f", "../recipes/zlib.mk", "install"])
        .arg(format!("CC={}", tools.cc.display()))
        .arg(format!("DESTDIR={}", staged.display()));
    tools.env(&mut make);
    run_cmd(make, "building zlib")?;
    packages::finish(root, &staged)
}

fn copy_port_source(source: &Path, destination: &Path) -> Result<(), String> {
    let mut cp = Command::new("cp");
    cp.arg("-a").arg(source).arg(destination);
    run_cmd(cp, &format!("copying port sources from {}", source.display()))
}
