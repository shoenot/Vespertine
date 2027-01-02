use vconfig::ConfigError;
use vconfig::manifest::{
    AppManifest,
    validate_component,
};
use vconfig::policy::{
    AppPolicy,
    BindKey,
    BindRule,
    DelegationRule,
    Grants,
};
use vespertine_abi::tag::*;
use vespertine_abi::{
    AccessRights as R,
    CapabilityID,
    Delegation,
};
use vstd::prelude::*;

use crate::issue::Account;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Supplier {
    Dawn,
    Caller,
}

#[derive(Debug)]
pub struct CapSpec {
    pub name: &'static str,
    pub supplier: Supplier,
    pub slots: &'static [(CapabilityID, R)],
}

pub const CATALOG: &[CapSpec] = &[
    CapSpec { name: "framebuffer", supplier: Supplier::Dawn, slots: &[(CAP_FRAMEBUFFER, R::READ.union(R::WRITE).union(R::MUTATE))] },
    CapSpec { name: "procman-list", supplier: Supplier::Dawn, slots: &[(CAP_PROCMAN, R::READ.union(R::LIST))] },
    CapSpec { name: "term-connect", supplier: Supplier::Caller, slots: &[(CAP_TERM_CONNECT, R::READ)] },
    CapSpec { name: "term-control", supplier: Supplier::Caller, slots: &[(CAP_APP_TERM_REQUEST, R::WRITE), (CAP_APP_TERM_REPLY, R::READ)] },
    CapSpec { name: "launch-unrestricted", supplier: Supplier::Dawn, slots: &[(CAP_LAUNCHER_CONNECT, R::READ)] },
    CapSpec { name: "spawn", supplier: Supplier::Dawn, slots: &[(CAP_SPAWNER_CONNECT, R::READ)] },
    CapSpec { name: "launch", supplier: Supplier::Dawn, slots: &[(CAP_LAUNCHER_CONNECT, R::READ)] },
    CapSpec { name: "service-control", supplier: Supplier::Dawn, slots: &[(CAP_SERVICE_CONTROL, R::READ)] },
];

/// only for system programs
pub const SYSTEM_CATALOG: &[CapSpec] = &[
    CapSpec { name: "log-reader", supplier: Supplier::Dawn, slots: &[(CAP_LOG_READER, R::READ)] },
    CapSpec { name: "service-publisher", supplier: Supplier::Dawn, slots: &[(CAP_SERVICE_PUBLISH, R::CREATE)] },
    CapSpec { name: "service-portal", supplier: Supplier::Caller, slots: &[(CAP_SERVICE_SERVE, R::MUTATE)] },
    CapSpec { name: "ready", supplier: Supplier::Caller, slots: &[(CAP_READY, R::MUTATE)] },
    CapSpec { name: "device-inventory", supplier: Supplier::Dawn, slots: &[(CAP_BOOT_DEVICE_INVENTORY, R::READ.union(R::CREATE))] },
    CapSpec { name: "driver-device", supplier: Supplier::Caller, slots: &[(CAP_DRIVER_DEVICE, R::READ.union(R::WRITE).union(R::MUTATE))], },
    CapSpec { name: "driver-source", supplier: Supplier::Dawn, slots: &[(CAP_DRIVER_SOURCE, R::READ)] },
    CapSpec { name: "volume-publisher", supplier: Supplier::Dawn, slots: &[(CAP_VOLUME_PUBLISH, R::CREATE)] },
];

#[derive(Debug)]
pub enum PlannedBind {
    Service(String),
    Capability { spec: &'static CapSpec, scope: Scope, delegation: Delegation },
    Device { name: String, at: String, rights: R },
    Tree { path: String, at: String, rights: R, scope: Scope },
    Home { rights: R },
    System { rights: R },
    Account { rights: R },
}

#[derive(Debug)]
pub struct PlannedAccept {
    pub spec: &'static CapSpec,
    pub optional: bool,
    pub delegation: Delegation,
}

#[derive(Debug, Clone, Copy)]
pub enum Root {
    Build,
    Inherit(R),
    Spawn,
}

#[derive(Debug)]
pub struct LaunchPlan {
    pub binds: Vec<PlannedBind>,
    pub accepts: Vec<PlannedAccept>,
    pub cwd: R,
    pub root: Root,
    pub arguments: R,
    pub run: R,
}

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum Scope {
    Shared,
    Independent,
}

impl Scope {
    pub fn delegation(self) -> Delegation {
        match self {
            Self::Shared => Delegation::Inheritable,
            Self::Independent => Delegation::Local,
        }
    }
}

fn delegation(rule: DelegationRule) -> Delegation {
    match rule {
        DelegationRule::Local => Delegation::Local,
        DelegationRule::Explicit => Delegation::Explicit,
        DelegationRule::Inheritable => Delegation::Inheritable,
    }
}

pub fn config_error(error: ConfigError) -> Error {
    match error {
        ConfigError::Invalid(message) => Error::invalid_argument(message),
        ConfigError::Parse(message) => Error::invalid_encoding(message),
        ConfigError::NotFound(message) => Error::not_found(message),
    }
}

pub fn plan(
    manifest: &AppManifest,
    policy: &AppPolicy,
    caller: Option<&LaunchPlan>,
    account: Option<&Account>,
) -> Result<LaunchPlan, Error> {
    if policy.app != manifest.application.id {
        return Err(Error::access_denied("launch policy names a different application".into()));
    }
    plan_grants(&manifest.grants, &policy.grants, caller, account)
}

pub fn plan_grants(wants: &Grants, allows: &Grants, caller: Option<&LaunchPlan>, account: Option<&Account>) -> Result<LaunchPlan, Error> {
    // a tree or device may be placed at several paths, but never twice at the same one
    let mut placed: Vec<(BindKey, String)> = Vec::with_capacity(wants.binds.len());
    let mut binds = Vec::with_capacity(wants.binds.len());
    for want in &wants.binds {
        let key = want.key().map_err(config_error)?;
        if account.is_none() && matches!(key, BindKey::Home | BindKey::Account | BindKey::System) {
            return Err(Error::invalid_argument(format!("a system program cannot bind {key:?}")));
        }
        let allow = match allowed_bind(&allows.binds, &key, want.independent) {
            Ok(rule) => rule,
            Err(_) if want.optional => continue,
            Err(error) => return Err(error),
        };
        if want.optional {
            match &key {
                BindKey::Device(_) if (rights(&want.rights)? & rights(&allow.rights)?).is_empty() => continue,
                BindKey::Tree(_) | BindKey::Home | BindKey::Account | BindKey::System
                    if !(rights(&want.rights)? & rights(&allow.rights)?).contains(R::TRAVERSE) =>
                {
                    continue;
                },
                _ => {},
            }
        }
        let scope = if want.independent {
            match &key {
                BindKey::Tree(_) => {},
                BindKey::Capability(name) if name == "procman-list" => {},
                _ => return Err(Error::invalid_argument(format!("unsupported independent binding {key:?}"))),
            }
            Scope::Independent
        } else {
            Scope::Shared
        };
        let mut bind = match &key {
            BindKey::Service(name) => {
                validate_component(name, "service name").map_err(config_error)?;
                PlannedBind::Service(name.clone())
            },
            BindKey::Capability(name) => {
                let delegation = if name == "launch-unrestricted" || want.independent {
                    Delegation::Local
                } else {
                    delegation(want.delegation.unwrap_or_default()).min(delegation(allow.delegation.unwrap_or_default()))
                };
                PlannedBind::Capability { spec: spec(name, Supplier::Dawn, account)?, scope, delegation }
            },
            BindKey::Device(name) => {
                validate_component(name, "device name").map_err(config_error)?;
                let at = match &want.at {
                    Some(path) => absolute(path, "device path")?,
                    None => format!("/Devices/{name}"),
                };
                PlannedBind::Device { name: name.clone(), at, rights: device_rights(want, allow)? }
            },
            BindKey::Tree(path) => {
                let path = absolute(path, "tree path")?;
                let at = match &want.at {
                    Some(at) => absolute(at, "tree placement")?,
                    None => path.clone(),
                };
                let rights = tree_rights(want, allow)?;
                if scope == Scope::Independent && !(R::READ | R::LIST | R::TRAVERSE).contains(rights) {
                    return Err(Error::access_denied(format!("independent tree {path} must be read only")));
                }
                PlannedBind::Tree { path, at, rights, scope }
            },
            BindKey::Home => PlannedBind::Home { rights: tree_rights(want, allow)? },
            BindKey::System => PlannedBind::System { rights: tree_rights(want, allow)? },
            BindKey::Account => PlannedBind::Account { rights: tree_rights(want, allow)? },
        };
        let at = match &bind {
            PlannedBind::Tree { at, .. } | PlannedBind::Device { at, .. } => at.clone(),
            _ => String::new(),
        };
        if placed.iter().any(|(k, a)| *k == key && *a == at) {
            return match at.is_empty() {
                true => Err(Error::invalid_argument(format!("duplicate binding {key:?}"))),
                false => Err(Error::invalid_argument(format!("duplicate binding {key:?} at {at}"))),
            };
        }
        if let Some(parent) = caller &&
            !parent.permits(&mut bind, account)
        {
            if want.optional {
                continue;
            };
            return Err(Error::access_denied(format!("caller cannot supply {key:?}")));
        }
        placed.push((key, at));
        binds.push(bind);
    }

    if binds
        .iter()
        .filter(|b| {
            matches!(b, PlannedBind::Capability { spec, .. }
        if matches!(spec.name, "launch" | "launch-unrestricted"))
        })
        .count() >
        1
    {
        return Err(Error::invalid_argument("multiple launcher grants".into()));
    }

    let mut accepts: Vec<PlannedAccept> = Vec::with_capacity(wants.accepts.len());
    for want in &wants.accepts {
        if accepts.iter().any(|planned| planned.spec.name == want.capability) {
            return Err(Error::invalid_argument(format!("duplicate accept '{}'", want.capability)));
        }
        let Some(allow) = allows.accepts.iter().find(|allow| allow.capability == want.capability) else {
            if want.optional {
                continue;
            };
            return Err(Error::access_denied(format!("policy does not allow accepting '{}'", want.capability)));
        };
        accepts.push(PlannedAccept {
            spec: spec(&want.capability, Supplier::Caller, account)?,
            optional: want.optional,
            delegation: delegation(want.delegation).min(delegation(allow.delegation)),
        });
    }

    // bindings can't nest
    let has = |test: fn(&PlannedBind) -> bool| binds.iter().any(test);
    if has(|bind| matches!(bind, PlannedBind::System { .. })) &&
        has(|bind| match bind {
            PlannedBind::Tree { path, at, .. } => path == at,
            PlannedBind::Home { .. } | PlannedBind::Service(_) | PlannedBind::Device { .. } => true,
            _ => false,
        })
    {
        return Err(Error::invalid_argument("a system bind already covers trees at their own path, home, devices, and services".into()));
    }
    if has(|bind| matches!(bind, PlannedBind::Account { .. })) && has(|bind| matches!(bind, PlannedBind::Home { .. })) {
        return Err(Error::invalid_argument("an account bind already covers home".into()));
    }

    let root = match (wants.root.inherit, allows.root.inherit) {
        (false, _) => Root::Build,
        (true, false) => return Err(Error::access_denied("policy does not allow inheriting the caller's view".into())),
        (true, true) => {
            if has(|bind| !matches!(bind, PlannedBind::Capability { .. })) ||
                !wants.cwd.rights.is_empty() ||
                !wants.arguments.rights.is_empty()
            {
                return Err(Error::invalid_argument(
                    "an app that inherits its view cannot declare namespace binds, [cwd], or [arguments]".into(),
                ));
            }
            let ceiling = rights(&wants.root.rights)? & rights(&allows.root.rights)?;
            if !ceiling.contains(R::TRAVERSE) {
                return Err(Error::access_denied("approved root rights lack traverse".into()));
            }
            Root::Inherit(ceiling)
        },
    };

    let arguments = rights(&wants.arguments.rights)? & rights(&allows.arguments.rights)?;
    let cwd = rights(&wants.cwd.rights)? & rights(&allows.cwd.rights)?;
    let run = rights(&allows.run.rights)?;
    Ok(LaunchPlan { binds, accepts, cwd, root, arguments, run })
}

fn allowed_bind<'a>(allows: &'a [BindRule], key: &BindKey, independent: bool) -> Result<&'a BindRule, Error> {
    allows
        .iter()
        .find(|rule| rule.independent == independent && rule.key().ok().as_ref() == Some(key))
        .ok_or_else(|| Error::access_denied(format!("policy does not allow binding {key:?} with independent={independent}").into()))
}

fn spec(name: &str, supplier: Supplier, account: Option<&Account>) -> Result<&'static CapSpec, Error> {
    let system = if account.is_none() { SYSTEM_CATALOG } else { &[] };
    let spec = CATALOG
        .iter()
        .chain(system)
        .find(|spec| spec.name == name)
        .ok_or_else(|| Error::not_found(format!("unknown capability '{name}'")))?;
    if spec.supplier != supplier {
        let place = if supplier == Supplier::Dawn { "[[bind]]" } else { "[[accept]]" };
        return Err(Error::invalid_argument(format!("capability '{name}' cannot appear in {place}")));
    }
    Ok(spec)
}

fn tree_rights(want: &BindRule, allow: &BindRule) -> Result<R, Error> {
    let approved = rights(&want.rights)? & rights(&allow.rights)?;
    if !approved.contains(R::TRAVERSE) {
        return Err(Error::access_denied("approved tree rights lack traverse".into()));
    }
    Ok(approved)
}

fn device_rights(want: &BindRule, allow: &BindRule) -> Result<R, Error> {
    let approved = rights(&want.rights)? & rights(&allow.rights)?;
    if approved.is_empty() {
        return Err(Error::access_denied("no device rights were approved".into()));
    }
    let allowed = if approved.contains(R::TRAVERSE) {
        R::TRAVERSE | R::LIST | R::READ | R::WRITE | R::CREATE | R::REMOVE
    } else {
        R::READ | R::WRITE | R::MUTATE
    };
    if !allowed.contains(approved) {
        return Err(Error::invalid_argument("unsupported rights for a device or device directory".into()));
    }
    Ok(approved)
}

fn absolute(path: &str, what: &str) -> Result<String, Error> {
    if !path.starts_with('/') || path == "/" || path.split('/').skip(1).any(|part| part.is_empty() || part == "." || part == "..") {
        return Err(Error::invalid_argument(format!("invalid {what} '{path}'")));
    }
    Ok(path.into())
}

pub fn rights(names: &[String]) -> Result<R, Error> {
    names.iter().try_fold(R::new(), |acc, name| {
        let right = match name.as_str() {
            "read" => R::READ,
            "write" => R::WRITE,
            "execute" => R::EXECUTE,
            "traverse" => R::TRAVERSE,
            "list" => R::LIST,
            "create" => R::CREATE,
            "remove" => R::REMOVE,
            "mutate" => R::MUTATE,
            other => return Err(Error::invalid_argument(format!("unknown right '{other}'"))),
        };
        Ok(acc | right)
    })
}

impl LaunchPlan {
    fn tree_limit(&self, path: &str, account: Option<&Account>) -> R {
        let mut best: Option<(usize, R)> = None;

        for bind in &self.binds {
            let (root, rights) = match (bind, account) {
                (PlannedBind::Tree { path, rights, scope: Scope::Shared, .. }, _) => (path.as_str(), *rights),
                (PlannedBind::Account { rights }, Some(account)) => (account.root.as_str(), *rights),
                (PlannedBind::Home { rights }, Some(account)) => (account.home.as_str(), *rights),
                (PlannedBind::System { rights }, _) => ("/", *rights),
                _ => continue,
            };

            if root != "/" && path != root && !path.strip_prefix(root).is_some_and(|s| s.starts_with('/')) {
                continue;
            }

            best = match best {
                Some((n, _)) if n > root.len() => best,
                Some((n, old)) if n == root.len() => Some((n, old & rights)),
                _ => Some((root.len(), rights)),
            };
        }

        best.map_or(R::new(), |(_, rights)| rights)
    }

    fn permits(&self, child: &mut PlannedBind, account: Option<&Account>) -> bool {
        match child {
            PlannedBind::Tree { scope: Scope::Independent, .. } | PlannedBind::Capability { scope: Scope::Independent, .. } => true,
            PlannedBind::Tree { path, rights, .. } => narrow_tree(rights, self.tree_limit(path, account)),
            PlannedBind::Home { rights } => account.is_some_and(|home| narrow_tree(rights, self.tree_limit(&home.home, account))),
            PlannedBind::Account { rights } => account.is_some_and(|root| narrow_tree(rights, self.tree_limit(&root.root, account))),
            PlannedBind::System { rights } => {
                let limit = self.binds.iter().find_map(|bind| match bind {
                    PlannedBind::System { rights } => Some(*rights),
                    _ => None,
                });
                limit.is_some_and(|held| narrow_tree(rights, held))
            },
            PlannedBind::Service(name) => self
                .binds
                .iter()
                .any(|bind| matches!(bind, PlannedBind::System { .. }) || matches!(bind, PlannedBind::Service(held) if held == name)),
            PlannedBind::Capability { spec, .. } if spec.name == "launch-unrestricted" => false,
            PlannedBind::Capability { spec, delegation, .. } => {
                let Some(held) = self.binds.iter().find_map(|bind| match bind {
                    PlannedBind::Capability { spec: held, scope: Scope::Shared, delegation } if held.name == spec.name => Some(*delegation),
                    _ => None,
                }) else {
                    return false;
                };
                if !held.inheritable() {
                    return false;
                }
                *delegation = (*delegation).min(held);
                true
            },
            PlannedBind::Device { name, rights, .. } => {
                let mut limit = R::new();
                for bind in &self.binds {
                    match bind {
                        PlannedBind::Device { name: held, rights, .. } if held == name => limit = limit | *rights,
                        PlannedBind::System { .. } => limit = limit | R::READ | R::WRITE | R::TRAVERSE | R::LIST,
                        _ => {},
                    }
                }
                let directory = rights.contains(R::TRAVERSE);
                *rights = *rights & limit;
                !rights.is_empty() && rights.contains(R::TRAVERSE) == directory
            },
        }
    }
}

fn narrow_tree(rights: &mut R, limit: R) -> bool {
    *rights = *rights & limit;
    rights.contains(R::TRAVERSE)
}
