use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use vconfig::ConfigError;
use vconfig::manifest::{
    AppManifest,
    validate_component,
};
use vconfig::policy::{
    AppPolicy,
    BindKey,
    BindRule,
    Grants,
};
use vespertine_abi::tag::*;
use vespertine_abi::{
    AccessRights as R,
    CapabilityID,
};
use vstd::prelude::*;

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
    CapSpec { name: "procman-create", supplier: Supplier::Dawn, slots: &[(CAP_PROCMAN, R::CREATE)] },
    CapSpec { name: "term-connect", supplier: Supplier::Caller, slots: &[(CAP_TERM_CONNECT, R::READ)] },
    CapSpec { name: "term-control", supplier: Supplier::Caller, slots: &[(CAP_APP_TERM_REQUEST, R::WRITE), (CAP_APP_TERM_REPLY, R::READ)] },
    CapSpec { name: "spawn", supplier: Supplier::Dawn, slots: &[(CAP_SPAWN, R::CREATE)] },
];

#[derive(Debug)]
pub enum PlannedBind {
    Service(String),
    Capability(&'static CapSpec),
    Device { name: String, at: String, rights: R },
    Tree { path: String, at: String, rights: R },
    Home { rights: R },
    System { rights: R },
    Account { rights: R },
}

#[derive(Debug)]
pub struct PlannedAccept {
    pub spec: &'static CapSpec,
    pub optional: bool,
}

#[derive(Debug)]
pub struct LaunchPlan {
    pub binds: Vec<PlannedBind>,
    pub accepts: Vec<PlannedAccept>,
    pub cwd: R,
    pub root: Option<R>,
    pub arguments: R,
    pub run: R,
}

pub fn config_error(error: ConfigError) -> Error {
    match error {
        ConfigError::Invalid(message) => Error::invalid_argument(message),
        ConfigError::Parse(message) => Error::invalid_encoding(message),
        ConfigError::NotFound(message) => Error::not_found(message),
    }
}

pub fn plan(manifest: &AppManifest, policy: &AppPolicy) -> Result<LaunchPlan, Error> {
    if policy.app != manifest.application.id {
        return Err(Error::access_denied("launch policy names a different application".into()));
    }
    plan_grants(&manifest.grants, &policy.grants)
}

pub fn plan_grants(wants: &Grants, allows: &Grants) -> Result<LaunchPlan, Error> {
    // a tree or device may be placed at several paths, but never twice at the same one
    let mut placed: Vec<(BindKey, String)> = Vec::with_capacity(wants.binds.len());
    let mut binds = Vec::with_capacity(wants.binds.len());
    for want in &wants.binds {
        let key = want.key().map_err(config_error)?;
        let allow = allowed_bind(&allows.binds, &key)?;
        let bind = match &key {
            BindKey::Service(name) => {
                validate_component(name, "service name").map_err(config_error)?;
                PlannedBind::Service(name.clone())
            },
            BindKey::Capability(name) => PlannedBind::Capability(spec(name, Supplier::Dawn)?),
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
                PlannedBind::Tree { path, at, rights: tree_rights(want, allow)? }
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
        placed.push((key, at));
        binds.push(bind);
    }

    let mut accepts: Vec<PlannedAccept> = Vec::with_capacity(wants.accepts.len());
    for want in &wants.accepts {
        if accepts.iter().any(|planned| planned.spec.name == want.capability) {
            return Err(Error::invalid_argument(format!("duplicate accept '{}'", want.capability)));
        }
        if !allows.accepts.iter().any(|allow| allow.capability == want.capability) {
            return Err(Error::access_denied(format!("policy does not allow accepting '{}'", want.capability)));
        }
        accepts.push(PlannedAccept { spec: spec(&want.capability, Supplier::Caller)?, optional: want.optional });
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
        (false, _) => None,
        (true, false) => return Err(Error::access_denied("policy does not allow inheriting the caller's view".into())),
        (true, true) => {
            if has(|bind| !matches!(bind, PlannedBind::Capability(_))) || !wants.cwd.rights.is_empty() || !wants.arguments.rights.is_empty()
            {
                return Err(Error::invalid_argument(
                    "an app that inherits its view cannot declare namespace binds, [cwd], or [arguments]".into(),
                ));
            }
            let ceiling = rights(&wants.root.rights)? & rights(&allows.root.rights)?;
            if !ceiling.contains(R::TRAVERSE) {
                return Err(Error::access_denied("approved root rights lack traverse".into()));
            }
            Some(ceiling)
        },
    };

    let arguments = rights(&wants.arguments.rights)? & rights(&allows.arguments.rights)?;
    let cwd = rights(&wants.cwd.rights)? & rights(&allows.cwd.rights)?;
    let run = rights(&allows.run.rights)?;
    Ok(LaunchPlan { binds, accepts, cwd, root, arguments, run })
}

fn allowed_bind<'a>(allows: &'a [BindRule], key: &BindKey) -> Result<&'a BindRule, Error> {
    allows
        .iter()
        .find(|rule| rule.key().ok().as_ref() == Some(key))
        .ok_or_else(|| Error::access_denied(format!("policy does not allow binding {key:?}")))
}

fn spec(name: &str, supplier: Supplier) -> Result<&'static CapSpec, Error> {
    let spec = CATALOG.iter().find(|spec| spec.name == name).ok_or_else(|| Error::not_found(format!("unknown capability '{name}'")))?;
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
    if !(R::READ | R::WRITE | R::MUTATE).contains(approved) {
        return Err(Error::invalid_argument("device rights are some of read, write and mutate".into()));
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
