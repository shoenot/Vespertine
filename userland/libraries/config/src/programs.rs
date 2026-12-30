use crate::ConfigError;
use crate::manifest::{
    parse_manifest,
    select_entrypoint,
};
use crate::policy::Grants;

const MIB: usize = 1024 * 1024;

pub const DRIVERS: &str = "/System/Drivers";

pub fn driver_path(name: &str) -> String { format!("{DRIVERS}/{name}.sys") }

pub fn bundle_name(path: &str) -> Option<&str> { path.rsplit('/').next()?.strip_suffix(".sys") }

/// what a `.sys` bundle's manifest says about launching it. being installed is its approval
#[derive(Debug, Clone)]
pub struct SystemProgram {
    pub binary: String,
    pub memory: usize,
    pub grants: Grants,
}

pub fn bundle_path(name: &str) -> String { format!("/System/Core/{name}.sys") }

pub fn parse_program(text: &str, description: &str) -> Result<SystemProgram, ConfigError> {
    let manifest = parse_manifest(text, description)?;
    let binary = select_entrypoint(&manifest, "main")?.binary;
    let memory = manifest
        .application
        .memory_mib
        .and_then(|mib| mib.checked_mul(MIB))
        .filter(|&memory| memory > 0)
        .ok_or_else(|| ConfigError::invalid(format!("{description} needs a valid memory_mib")))?;
    Ok(SystemProgram { binary, memory, grants: manifest.grants })
}
