use crate::{checkout, copy_file, create_dir, packages, remove_dir, run_cmd};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use libnyx::build::{Recipe, read_recipe};

const VESPERTINE_PORTS_DIR: &str = "projects/vespertine/ports";
const SOURCES: &str = "sources";

struct Toolchain {
    bin: PathBuf,
    clang: PathBuf,
    cc: PathBuf,
    sysroot: PathBuf,
}

impl Toolchain {
    fn env(&self, command: &mut Command) {
        let mut paths = vec![self.bin.clone()];
        paths.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()));
        command
            .env("PATH", std::env::join_paths(paths).expect("PATH entries contain no separator"))
            .env("VESPERTINE_CLANG_CONFIG", &self.clang)
            .env("VESPERTINE_CC", &self.cc)
            .env("PKG_CONFIG_LIBDIR", self.sysroot.join("System/Libraries/pkgconfig"))
            .env("PKG_CONFIG_SYSROOT_DIR", &self.sysroot)
            .env_remove("PKG_CONFIG_PATH");
    }
}

fn configure_clang(ports: &Path, toolchain: &Path, sysroot: &Path) -> Result<(), String> {
    create_dir(toolchain)?;
    let sysroot = sysroot.to_str().ok_or("sysroot path must be UTF-8")?;
    let sysroot = sysroot.replace('\\', "\\\\").replace('"', "\\\"");
    let template = ports.join("x86_64-vespertine.cfg");
    let config = fs::read_to_string(&template)
        .map_err(|e| format!("reading {}: {e}", template.display()))?;
    let config = config.replace("<CFGDIR>/../assets/disk", &sysroot);
    let output = toolchain.join("x86_64-vespertine.cfg");
    if fs::read_to_string(&output).ok().as_deref() != Some(config.as_str()) {
        fs::write(&output, config).map_err(|e| format!("writing {}: {e}", output.display()))?;
    }
    Ok(())
}

fn visit<'a>(
    name: &'a str,
    catalog: &'a BTreeMap<String, Recipe>,
    visiting: &mut BTreeSet<&'a str>,
    done: &mut BTreeSet<&'a str>,
    order: &mut Vec<&'a str>,
) -> Result<(), String> {
    if done.contains(name) {
        return Ok(());
    }
    let recipe = catalog
        .get(name)
        .ok_or_else(|| format!("unknown port {name}"))?;
    if !visiting.insert(name) {
        return Err(format!("build dependency cycle at {name}"));
    }
    for dep in &recipe.build.depends {
        visit(dep, catalog, visiting, done, order).map_err(|e| format!("{name}: {e}"))?;
    }
    visiting.remove(name);
    done.insert(name);
    order.push(name);
    Ok(())
}

pub(crate) fn build_ports(root: &Path, names: &[String]) -> Result<(), String> {
    let ports = checkout(
        "VESPERTINE_PORTS_DIR",
        VESPERTINE_PORTS_DIR,
        "recipes/application.mk",
    )?;
    let defs = ports.join("catalog");
    let mut catalog = BTreeMap::new();
    for entry in fs::read_dir(&defs).map_err(|e| e.to_string())? {
        let path = entry.map_err(|e| e.to_string())?.path();
        if !path.is_dir() {
            continue;
        }
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or("non-UTF8 port name")?;
        catalog.insert(
            name.to_owned(),
            read_recipe(&path.join("package.toml")).map_err(|e| e.to_string())?,
        );
    }
    let requested: Vec<_> = if names.is_empty() {
        catalog.keys().collect()
    } else {
        names.iter().collect()
    };
    let (mut visiting, mut done, mut order) = (BTreeSet::new(), BTreeSet::new(), Vec::new());
    for name in requested {
        visit(name, &catalog, &mut visiting, &mut done, &mut order)?;
    }

    let sysroot = packages::sysroot(root);
    if !sysroot.join("System/Libraries/libc.so").is_file() {
        return Err("run cargo x mlibc to build the C sysroot".into());
    }
    let work = root.join("target/ports");
    let toolchain = work.join("toolchain");
    configure_clang(&ports, &toolchain, &sysroot)?;
    let tools = Toolchain {
        bin: checkout("VESPERTINE_TOOLCHAIN_DIR", crate::TOOLCHAIN_DIR, "prefix/bin/clang")?
            .join("prefix/bin"),
        clang: toolchain.join("x86_64-vespertine.cfg"),
        cc: ports.join("vespertine-cc"),
        sysroot,
    };
    let sources = work.join("sources");
    create_dir(&sources)?;
    copy_sources(&ports.join("recipes"), &sources.join("recipes"))?;
    for name in order {
        let source = ports.join(SOURCES).join(name);
        if !source.is_dir()
            || fs::read_dir(&source)
                .map_err(|e| e.to_string())?
                .next()
                .is_none()
        {
            let mut git = Command::new("git");
            git.current_dir(&ports)
                .args(["submodule", "update", "--init", "--"])
                .arg(format!("{SOURCES}/{name}"));
            run_cmd(git, &format!("initializing source for {name}"))?;
        }
        let dir = sources.join(name);
        copy_sources(&source, &dir)?;
        copy_file(
            &defs.join(name).join("vespertine.mk"),
            &dir.join("vespertine.mk"),
        )?;
        let staged = packages::RecipeStage::new(root, &defs.join(name).join("package.toml"))?;
        let mut make = Command::new("make");
        make.current_dir(&dir)
            .args(["-rR", "-f", "vespertine.mk", "package"])
            .arg(format!("PORTS_DIR={}", ports.display()))
            .arg(format!(
                "BUILD={}",
                dir.join("build-vespertine-xtask").display()
            ))
            .arg(format!("SYSROOT={}", tools.sysroot.display()))
            .arg(format!("DESTDIR={}", staged.artifacts.display()))
            .arg(format!("CLANG_CONFIG={}", tools.clang.display()));
        tools.env(&mut make);
        run_cmd(make, &format!("building {name}"))?;
        staged.finish(root, &source)?;
    }
    Ok(())
}

fn copy_sources(from: &Path, to: &Path) -> Result<(), String> {
    remove_dir(to)?;
    create_dir(to)?;
    let mut cp = Command::new("rsync");
    cp.args([
        "-a",
        "--exclude=.git",
        "--exclude=*.o",
        "--exclude=build-vespertine-xtask",
    ])
    .arg(from.join("."))
    .arg(to);
    run_cmd(cp, &format!("copying {}", from.display()))
}
