use alloc::format;
use alloc::string::{
    String,
    ToString,
};

use serde::Serialize;
use toml::Table;
use vconfig::ConfigError;
use vconfig::manifest::parse_manifest;

use crate::record::render;

pub const POLICY_APPS: &str = "/System/Policy/Apps";

const GRANT_KEYS: &[&str] = &["bind", "accept", "cwd", "root", "arguments", "run"];

pub struct UnsafePolicy {
    pub app: String,
    pub text: String,
}

#[derive(Serialize)]
struct Header<'a> {
    app: &'a str,
}

// approves everything
pub fn unsafe_policy(manifest: &str, description: &str) -> Result<UnsafePolicy, ConfigError> {
    let app = parse_manifest(manifest, description)?.application.id;
    let mut table = toml::from_str::<Table>(manifest)
        .map_err(|error| ConfigError::parse(format!("invalid application manifest {description}: {error:?}")))?;

    let mut grants = Table::new();
    for key in GRANT_KEYS {
        if let Some(value) = table.remove(*key) {
            grants.insert((*key).into(), value);
        }
    }

    let mut text = format!("# written by `nyx trust-unsafe` from {description}\n");
    text.push_str(&render(&Header { app: &app }).map_err(|e| ConfigError::invalid(e.to_string()))?);
    if !grants.is_empty() {
        text.push('\n');
        text.push_str(&render(&grants).map_err(|e| ConfigError::invalid(e.to_string()))?);
    }
    Ok(UnsafePolicy { app, text })
}
