use serde::Deserialize;

use crate::ConfigError;

#[derive(Debug, Default, Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DelegationRule {
    Local,
    Explicit,
    #[default]
    Inheritable,
}

/// something dawn supplies from its own authority.
/// exactly one of service, capability, tree, home, system or account.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BindRule {
    #[serde(default)]
    pub service: Option<String>,
    #[serde(default)]
    pub capability: Option<String>,
    #[serde(default)]
    pub delegation: Option<DelegationRule>,
    #[serde(default)]
    pub tree: Option<String>,
    #[serde(default)]
    pub home: bool,
    /// the whole volume at its own paths, plus /Volumes/Root and /Services
    #[serde(default)]
    pub system: bool,
    /// the account root, e.g. /Users/Dev
    #[serde(default)]
    pub account: bool,
    #[serde(default)]
    pub rights: Vec<String>,
    /// a published device in /Devices
    #[serde(default)]
    pub device: Option<String>,
    /// where a device or tree appears in child's view. default is its own path
    #[serde(default)]
    pub at: Option<String>,
    /// granted to this app alone
    #[serde(default)]
    pub independent: bool,
    /// may be omitted if the policy or caller doesn't authorize this bind
    #[serde(default)]
    pub optional: bool,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArgumentsRule {
    #[serde(default)]
    pub rights: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BindKey {
    Service(String),
    Capability(String),
    Device(String),
    Tree(String),
    Home,
    System,
    Account,
}

impl BindRule {
    pub fn key(&self) -> Result<BindKey, ConfigError> {
        let named = [
            self.service.is_some(),
            self.capability.is_some(),
            self.device.is_some(),
            self.tree.is_some(),
            self.home,
            self.system,
            self.account,
        ];
        if named.iter().filter(|&&set| set).count() != 1 {
            return Err(ConfigError::invalid(
                "a [[bind]] names exactly one of service, capability, device, tree, home, system or account".into(),
            ));
        }

        let key = if let Some(name) = &self.service {
            BindKey::Service(name.clone())
        } else if let Some(name) = &self.capability {
            BindKey::Capability(name.clone())
        } else if let Some(name) = &self.device {
            BindKey::Device(name.clone())
        } else if let Some(path) = &self.tree {
            BindKey::Tree(path.clone())
        } else if self.home {
            BindKey::Home
        } else if self.system {
            BindKey::System
        } else {
            BindKey::Account
        };

        if self.at.is_some() && !matches!(key, BindKey::Device(_) | BindKey::Tree(_)) {
            return Err(ConfigError::invalid("only a device or tree [[bind]] takes `at`".into()));
        }

        if self.delegation.is_some() && self.capability.is_none() {
            return Err(ConfigError::invalid("only capability binds take delegation".into()));
        }

        let wants_rights = !matches!(key, BindKey::Service(_) | BindKey::Capability(_));
        if wants_rights == self.rights.is_empty() {
            let message = if wants_rights { "this [[bind]] needs rights" } else { "service and capability binds take no rights" };
            return Err(ConfigError::invalid(message.into()));
        }
        Ok(key)
    }
}

/// something the caller supplies through the launcher
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AcceptRule {
    pub capability: String,
    #[serde(default)]
    pub delegation: DelegationRule,
    #[serde(default)]
    pub optional: bool,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CwdRule {
    #[serde(default)]
    pub rights: Vec<String>,
}

/// run in the caller's namespace instead of a built one, limited to `rights`
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RootRule {
    #[serde(default)]
    pub inherit: bool,
    #[serde(default)]
    pub rights: Vec<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct Grants {
    #[serde(default, rename = "bind")]
    pub binds: Vec<BindRule>,
    #[serde(default, rename = "accept")]
    pub accepts: Vec<AcceptRule>,
    #[serde(default)]
    pub cwd: CwdRule,
    #[serde(default)]
    pub root: RootRule,
    #[serde(default)]
    pub arguments: ArgumentsRule,
    #[serde(default)]
    pub run: ArgumentsRule,
}

#[derive(Debug, Clone, Deserialize)]
pub struct AppPolicy {
    /// Only this installed executable may receive launch-unrestricted.
    #[serde(default)]
    pub launcher_image: Option<String>,
    pub app: String,
    #[serde(flatten)]
    pub grants: Grants,
}

pub fn parse_policy(text: &str, description: &str) -> Result<AppPolicy, ConfigError> {
    toml::from_str::<AppPolicy>(text).map_err(|error| ConfigError::parse(format!("invalid launch policy {description}: {error:?}")))
}
