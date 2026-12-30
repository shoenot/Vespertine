use std::ffi::OsStr;
use std::path::{
    Path,
    PathBuf,
};
use std::process::Command;
use std::{
    env,
    fs,
};

const SOURCE_DIRS: &[&str] = &["core", "core/ipv4", "core/ipv6"];
const SOURCE_FILES: &[&str] = &["netif/ethernet.c"];

const WARNINGS: &[&str] = &["-Wall", "-Wextra", "-Wno-tautological-constant-out-of-range-compare"];

const BINDINGS: &[&str] = &[
    "lwip_init",
    "netif_.*",
    "pbuf_.*",
    "sys_check_timeouts",
    "sys_timeouts_sleeptime",
    "dhcp_.*",
    "etharp_output",
    "ethip6_output",
    "ethernet_input",
    "dns_gethostbyname_addrtype",
    "tcp_new_ip_type",
    "tcp_arg",
    "tcp_recv",
    "tcp_sent",
    "tcp_err",
    "tcp_connect",
    "tcp_write",
    "tcp_output",
    "tcp_recved",
    "tcp_close",
    "tcp_abort",
    "tcp_shutdown",
];

const VALUES: &[&str] =
    &[
        "NETIF_FLAG_.*", "ETH_HWADDR_LEN", "SIZEOF_ETH_HDR", "LWIP_DNS_ADDRTYPE_.*", "TCP_WRITE_FLAG_COPY", "TCP_WND", "TF_WND_SCALE", 
        "TCP_TTL", "TF_NODELAY", "SOF_KEEPALIVE", "netif_default", "netif_list",
    ];

const TYPES: &[&str] = &["err_enum_t", "lwip_ip_addr_type"];

fn bindings(header: &Path, includes: &[&Path], cflags: &str, out: &Path) {
    let mut builder = bindgen::Builder::default()
        .header(header.to_str().expect("a UTF-8 path"))
        .use_core()
        .ctypes_prefix("core::ffi")
        .prepend_enum_name(false)
        .layout_tests(false)
        .generate_comments(false)
        .clang_args(cflags.split_whitespace())
        .clang_args(includes.iter().map(|include| format!("-I{}", include.display())));
    for function in BINDINGS {
        builder = builder.allowlist_function(function);
    }
    for constant in VALUES {
        builder = builder.allowlist_var(constant);
    }
    for kind in TYPES {
        builder = builder.allowlist_type(kind);
    }
    builder.generate().expect("generating lwIP's bindings").write_to_file(out.join("lwip.rs")).expect("writing lwIP's bindings");
}

fn run(mut command: Command) {
    let status = command.status().unwrap_or_else(|error| panic!("running {command:?}: {error}"));
    assert!(status.success(), "{command:?} failed with {status}");
}

fn sources(lwip: &Path) -> Vec<PathBuf> {
    let mut sources: Vec<PathBuf> = SOURCE_FILES.iter().map(|file| lwip.join(file)).collect();
    for dir in SOURCE_DIRS {
        for entry in fs::read_dir(lwip.join(dir)).expect("listing lwIP's sources") {
            let path = entry.expect("listing lwIP's sources").path();
            if path.extension().is_some_and(|extension| extension == "c") {
                sources.push(path);
            }
        }
    }
    sources.sort();
    sources
}

fn main() {
    let manifest = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("cargo sets CARGO_MANIFEST_DIR"));
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("cargo sets OUT_DIR"));
    let lwip = manifest.join("lwip/src");
    let port = manifest.join("port/include");
    let cflags = env::var("DEP_VLIBC_CFLAGS").expect("vlibc exports its C flags");
    let libc_include = env::var("DEP_VLIBC_INCLUDE").expect("vlibc exports its headers");
    let lwip_include = lwip.join("include");
    let includes = [port.as_path(), Path::new(&libc_include), &lwip_include];
    bindings(&manifest.join("port/bindings.h"), &includes, &cflags, &out);

    // file names are unique across these directories, so objects can share one directory
    let mut objects = Vec::new();
    for source in sources(&lwip) {
        let object = out.join(source.file_name().expect("a source has a name")).with_extension("o");
        let mut clang = Command::new("clang");
        clang
            .args(cflags.split_whitespace())
            .args(WARNINGS)
            .args(includes.iter().flat_map(|include| [OsStr::new("-I"), include.as_os_str()]))
            .arg("-c")
            .arg(&source)
            .arg("-o")
            .arg(&object);
        run(clang);
        objects.push(object);
    }

    let archive = out.join("liblwip.a");
    let _ = fs::remove_file(&archive);
    let mut ar = Command::new("llvm-ar");
    ar.arg("crs").arg(&archive).args(&objects);
    run(ar);

    println!("cargo::rustc-link-search=native={}", out.display());
    println!("cargo::rustc-link-lib=static=lwip");
    println!("cargo::rerun-if-changed=lwip/src");
    println!("cargo::rerun-if-changed=port");
}
