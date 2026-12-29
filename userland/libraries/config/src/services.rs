use std::collections::BTreeMap;

use serde::{
    Deserialize,
    Serialize,
};

use crate::ConfigError;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RestartPolicy {
    #[default]
    Always,
    Limited,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServiceDefinition {
    #[serde(default)]
    pub publishes: Option<String>,
    #[serde(default)]
    pub required: bool,
    #[serde(default)]
    pub restart: RestartPolicy,
}

#[derive(Debug, Default, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ServicePolicy {
    #[serde(default)]
    pub enabled: BTreeMap<String, bool>,
}

pub fn parse_definition(text: &str, description: &str) -> Result<ServiceDefinition, ConfigError> {
    toml::from_str(text).map_err(|error| ConfigError::parse(format!("invalid service definition {description}: {error}")))
}

pub fn parse_service_policy(text: &str, description: &str) -> Result<ServicePolicy, ConfigError> {
    toml::from_str(text).map_err(|error| ConfigError::parse(format!("invalid service policy {description}: {error}")))
}

pub fn render_service_policy(policy: &ServicePolicy) -> Result<String, ConfigError> {
    toml::to_string(policy).map_err(|error| ConfigError::invalid(format!("cannot write service policy: {error}")))
}
