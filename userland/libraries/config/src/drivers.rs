use serde::Deserialize;
use crate::ConfigError;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeviceMatch {
    pub vendor: u16,
    pub device: u16,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DriverDefinition {
    pub executable: String,
    pub publishes: String,
    pub memory_mib: usize,
    #[serde(rename = "match")]
    pub matches: Vec<DeviceMatch>,
}

pub fn parse_driver(text: &str, description: &str) -> Result<DriverDefinition, ConfigError> {
    toml::from_str(text).map_err(|error| ConfigError::parse(format!("invalid driver definition {description}: {error}")))
}
