use std::path::{
    Path,
    PathBuf,
};
use std::process::Command;
use std::{
    env,
    fs,
};

use crate::{
    copy_file,
    create_dir,
    remove_dir,
    run_cmd,
    TARGET_NAME,
};

// Source checkout defaults. Relative paths are resolved from the home directory.
const VESPERTINE_PORTS_DIR: &str = "projects/vespertine/ports";
const VESPERTINE_MLIBC_DIR: &str = "projects/vespertine/mlibc";

const LIBVESPERTINE_HEADERS: &[&str] = &[
    "system.h",
    "service.h",
    "pipeline.h",
];

pub(crate) fn build_libvespertine(root: &Path, assets_disk: &Path) -> Result<(), String> {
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
    let libraries = assets_disk.join("System/Libraries");
    let headers = assets_disk.join("System/Headers/vespertine");

    create_dir(&libraries)?;
    create_dir(&headers)?;
    copy_file(&archive, &libraries.join("libvespertine.a"))?;

    for name in LIBVESPERTINE_HEADERS {
        copy_file(&include.join(name), &headers.join(name))?;
    }

    Ok(())
}

pub(crate) fn build_mlibc(root: &Path, assets_disk: &Path) -> Result<(), String> {
    build_libvespertine(root, assets_disk)?;
    let source = checkout("VESPERTINE_MLIBC_DIR", VESPERTINE_MLIBC_DIR, "meson.build")?;
    let build = root.join("target/ports/mlibc");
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
        meson.arg(format!("-Dvespertine_sysroot={}", assets_disk.display()));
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
    }

    let mut ninja = Command::new("ninja");
    ninja.arg("-C").arg(&build).arg("install").env("DESTDIR", assets_disk);
    run_cmd(ninja, "building and installing mlibc")
}

pub(crate) fn build_ports(root: &Path, assets_disk: &Path) -> Result<(), String> {
    let ports = checkout("VESPERTINE_PORTS_DIR", VESPERTINE_PORTS_DIR, "recipes/application.mk")?;
    let apps = port_apps(&ports)?;
    build_mlibc(root, assets_disk)?;

    let work = root.join("target/ports");
    let sources = work.join("sources");
    remove_dir(&sources)?;
    create_dir(&sources)?;
    copy_port_source(&ports.join("recipes"), &sources)?;

    let toolchain = work.join("toolchain");
    let base_config = toolchain.join("x86_64-vespertine-base.cfg");
    let clang_config = toolchain.join("x86_64-vespertine.cfg");
    configure_clang(&ports, &toolchain, assets_disk)?;

    if apps.iter().any(|app| app.file_name().is_some_and(|name| name == "grep" || name == "minigzip")) {
        install_zlib(&ports, &sources, assets_disk, &clang_config)?;
    }

    let sdk = work.join("ncurses-sdk");
    let ncurses = ports.join("ncurses");
    if ncurses.join("vespertine.mk").is_file() {
        let mut make = port_make(&ncurses, "install", assets_disk, &clang_config, &base_config);
        make.arg(format!("BUILD={}", work.join("ncurses-build").display())).arg(format!("SDK={}", sdk.display()));
        run_cmd(make, "building and installing ncurses")?;
    }

    for app in apps {
        let name = app.file_name().expect("port app path has a name");
        let make = if name == "nano" {
            let mut make = port_make(&app, "package", assets_disk, &clang_config, &base_config);
            make.arg(format!("BUILD={}", work.join("nano-build").display())).arg(format!("NCURSES_SDK={}", sdk.join("System").display()));
            make
        } else {
            copy_port_source(&app, &sources)?;
            let mut make = port_make(&sources.join(name), "package", assets_disk, &clang_config, &base_config);
            // The checkout may contain binaries and objects from a previous toolchain.
            make.arg("-B");
            make
        };
        run_cmd(make, &format!("packaging port {}", app.display()))?;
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
        if path.file_name().is_some_and(|name| name != "ncurses") && path.join("vespertine.mk").is_file() {
            apps.push(path);
        }
    }
    apps.sort();
    Ok(apps)
}

fn configure_clang(ports: &Path, toolchain: &Path, assets_disk: &Path) -> Result<(), String> {
    create_dir(toolchain)?;
    let assets = assets_disk.to_str().ok_or("disk asset path must be UTF-8")?;
    let assets = assets.replace('\\', "\\\\").replace('"', "\\\"");
    for name in ["x86_64-vespertine-base.cfg", "x86_64-vespertine.cfg"] {
        let template = ports.join(name);
        let config = fs::read_to_string(&template).map_err(|e| format!("reading {}: {e}", template.display()))?;
        let config = config.replace("<CFGDIR>/../assets/disk", &assets);
        let output = toolchain.join(name);
        if fs::read_to_string(&output).ok().as_deref() != Some(config.as_str()) {
            fs::write(&output, config).map_err(|e| format!("writing {}: {e}", output.display()))?;
        }
    }
    Ok(())
}

fn port_make(app: &Path, target: &str, assets_disk: &Path, clang_config: &Path, base_config: &Path) -> Command {
    let mut make = Command::new("make");
    make.current_dir(app)
        .args(["-rR", "-f", "vespertine.mk", target])
        .arg(format!("ASSETS_ROOT={}", assets_disk.display()))
        .arg(format!("CLANG_CONFIG={}", clang_config.display()))
        .env("VESPERTINE_CLANG_CONFIG", clang_config)
        .env("VESPERTINE_BASE_CONFIG", base_config)
        .env("VESPERTINE_SYSTEM_LIBS", assets_disk.join("System/Libraries"));
    make
}

fn copy_port_source(source: &Path, destination: &Path) -> Result<(), String> {
    let mut cp = Command::new("cp");
    cp.arg("-a").arg(source).arg(destination);
    run_cmd(cp, &format!("copying port sources from {}", source.display()))
}

fn install_zlib(ports: &Path, sources: &Path, assets_disk: &Path, clang_config: &Path) -> Result<(), String> {
    let source = ports.join("zlib");
    if !source.join("zlib.h").is_file() {
        let mut git = Command::new("git");
        git.current_dir(ports).args(["submodule", "update", "--init", "--", "zlib"]);
        run_cmd(git, "initializing pinned zlib source")?;
    }

    copy_port_source(&source, sources)?;
    let source = sources.join("zlib");
    let mut make = Command::new("make");
    make.current_dir(&source)
        .args(["-rR", "-B", "-f", "../recipes/zlib.mk"])
        .arg(format!("CC=clang --config {}", clang_config.display()))
        .args(["AR=llvm-ar", "RANLIB=llvm-ranlib"]);
    run_cmd(make, "building zlib")?;

    let libraries = assets_disk.join("System/Libraries");
    let headers = assets_disk.join("System/Headers");
    create_dir(&libraries)?;
    create_dir(&headers)?;
    copy_file(&source.join("libz.a"), &libraries.join("libz.a"))?;
    for name in ["zlib.h", "zconf.h"] {
        copy_file(&source.join(name), &headers.join(name))?;
    }
    Ok(())
}
