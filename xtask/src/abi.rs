use std::fs;
use std::path::{Path, PathBuf};

use vespertine_abi::app::termios::{Termios, WinSize};
use vespertine_abi::*;

use crate::checkout;
use crate::mlibc::VESPERTINE_MLIBC_DIR;

macro_rules! abi_types {
    ($($ty:ident),* $(,)?) => {
        const ABI_TYPES: &[(&str, usize, usize)] = &[$((stringify!($ty), size_of::<$ty>(), align_of::<$ty>())),*];
    };
}

abi_types!(
    Invocation,
    PathOp,
    LinkPolicy,
    WaitItem,
    View,
    ImageRequest,
    SpawnRequest,
    ChannelGrant,
    RootMode,
    SpawnCredentials,
    GrantRequest,
    GrantMode,
    Delegation,
    CapabilityGrant,
    ProcessInitPackage,
    FileStat,
    FsStats,
    FilesystemFlags,
    FilesystemKind,
    DirEntryType,
    DiskUsage,
    ProcInfo,
    ProcState,
    ProcTermReason,
    ProcSignal,
    ProcSignalSet,
    TaskGroupInfo,
    SysInfoSnapshot,
    PortEvent,
    IoCompletion,
    Termios,
    WinSize,
    SysError,
    ObjectType,
    AccessRights,
    Signal,
    UserID,
    HandleID,
    CapabilityID,
);

struct Header {
    krate: PathBuf,
    output: PathBuf,
    include: Vec<String>,
    trailer: Option<String>,
}

fn layout_asserts() -> String {
    let mut out = String::from("\n");
    for (name, size, align) in ABI_TYPES {
        out += &format!("static_assert(sizeof({name}) == {size} && alignof({name}) == {align}, \"{name} layout\");\n");
    }
    out
}

fn headers(root: &Path) -> Result<Vec<Header>, String> {
    let mlibc = checkout("VESPERTINE_MLIBC_DIR", VESPERTINE_MLIBC_DIR, "meson.build")?;
    Ok(vec![
        Header {
            krate: root.join("lib/vespertine-abi"),
            output: mlibc.join("sysdeps/vespertine/include/abi/vespertine_abi.hpp"),
            include: ABI_TYPES.iter().map(|(name, ..)| name.to_string()).collect(),
            trailer: Some(layout_asserts()),
        },
        Header {
            krate: root.join("lib/libvespertine"),
            output: root.join("lib/libvespertine/include/vespertine/vespertine.h"),
            include: Vec::new(),
            trailer: None,
        },
    ])
}

fn generate(header: &Header) -> Result<Vec<u8>, String> {
    let mut config = cbindgen::Config::from_file(header.krate.join("cbindgen.toml"))?;
    config.export.include.extend(header.include.iter().cloned());
    if header.trailer.is_some() {
        config.trailer = header.trailer.clone();
    }
    let bindings = cbindgen::Builder::new()
        .with_config(config)
        .with_crate(&header.krate)
        .generate()
        .map_err(|e| format!("generating {}: {e}", header.output.display()))?;
    let mut bytes = Vec::new();
    bindings.write(&mut bytes);
    Ok(bytes)
}

pub(crate) fn sync(root: &Path, check: bool) -> Result<(), String> {
    let mut stale = Vec::new();
    for header in headers(root)? {
        let bytes = generate(&header)?;
        if fs::read(&header.output).is_ok_and(|current| current == bytes) {
            continue;
        }
        if check {
            stale.push(header.output.display().to_string());
            continue;
        }
        fs::write(&header.output, &bytes).map_err(|e| format!("writing {}: {e}", header.output.display()))?;
        println!("[INFO] wrote {}", header.output.display());
    }
    if stale.is_empty() {
        Ok(())
    } else {
        Err(format!("stale generated headers: {}", stale.join(", ")))
    }
}
