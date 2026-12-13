use crate::{TOOLCHAIN_DIR, checkout, packages, run_cmd};
use libnyx::manifest::PackageInfo;
use std::{path::Path, process::Command};

pub(crate) fn package_runtimes(root: &Path) -> Result<(), String> {
    let toolchain = checkout("VESPERTINE_TOOLCHAIN_DIR", TOOLCHAIN_DIR, "build.sh")?;
    let built = toolchain.join("runtimes-root");
    if !built.join("System/Libraries/libc++.so.1").exists() {
        return Err(format!(
            "{} has no libc++. Run {}/build.sh first",
            built.display(),
            toolchain.display()
        ));
    }

    let staged = packages::stage(
        root,
        &PackageInfo::new(
            "ports.llvm.libcxx",
            "libcxx",
            packages::git_revision(&toolchain.join("llvm-project")),
        ),
    )?;

    let mut cp = Command::new("cp");
    cp.arg("-a").arg(built.join("System")).arg(&staged);
    run_cmd(cp, "staging the C++ runtimes")?;

    // libc++abi's headers land outside System/ unless build.sh sets LIBCXXABI_INSTALL_INCLUDE_DIR
    let abi_headers = built.join("include/c++/v1");
    if abi_headers.is_dir() {
        let mut cp = Command::new("cp");
        cp.arg("-a")
            .arg(format!("{}/.", abi_headers.display()))
            .arg(staged.join("System/Headers/c++/v1"));
        run_cmd(cp, "staging the libc++abi headers")?;
    }

    packages::finish(root, &staged)
}
