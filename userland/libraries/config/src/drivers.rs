use serde::Deserialize;
use crate::ConfigError;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeviceMatch {
    pub vendor: u16,
    pub device: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DeviceClass {
    Network,
    Storage,
}

impl DeviceClass {
    pub const ALL: &[Self] = &[Self::Network, Self::Storage];

    pub fn directory(self) -> &'static str {
        match self {
            Self::Network => "Network",
            Self::Storage => "Storage"
        }
    }

    pub fn entry_prefix(self) -> &'static str {
        match self {
            Self::Network => "Link",
            Self::Storage => "Disk",
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DriverDefinition {
    pub class: DeviceClass,
    #[serde(rename = "match")]
    pub matches: Vec<DeviceMatch>,
}

pub fn parse_driver(text: &str, description: &str) -> Result<DriverDefinition, ConfigError> {
    let driver: DriverDefinition =
        toml::from_str(text).map_err(|error| ConfigError::parse(format!("invalid driver definition {description}: {error}")))?;
    if driver.matches.is_empty() {
        return Err(ConfigError::invalid(format!("{description} matches no devices")));
    }
    Ok(driver)
}
