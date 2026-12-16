extern crate alloc;
use alloc::collections::BTreeMap;

use vconfig::ConfigError;
use vconfig::manifest::{
    AppManifest,
    EntrypointMetadata,
    parse_manifest,
    select_entrypoint as config_select_entrypoint,
};
use vconfig::registry::{
    ApplicationRecord,
    InstallationMetadata,
    parse_registry_file,
    parse_registry_index,
};
use vstd::prelude::*;
use vstd::typed::DateTimeValue;
use vstd::vreg::ResolvedApplication;

const REGISTRY_PATH: &str = "/System/Registry/Applications";

#[derive(Debug, Clone)]
pub struct LaunchTarget {
    pub command: String,
    pub app_id: String,
    pub bundle: String,
    pub entrypoint: String,
}

pub struct RegisteredApplication {
    record: ApplicationRecord,
    installation: InstallationMetadata,
}

pub struct AppRegistry {
    apps: BTreeMap<String, RegisteredApplication>,
    aliases: BTreeMap<String, (String, String)>,
    /// applications left out of this load, and why. one broken bundle doesn't take the rest down
    pub skipped: Vec<(String, Error)>,
}

const REGISTRY_INDEX: &str = "/System/Registry/index.toml";

fn config_error(error: ConfigError) -> Error {
    match error {
        ConfigError::Invalid(message) => Error::invalid_argument(message),
        ConfigError::Parse(message) => Error::invalid_encoding(message),
        ConfigError::NotFound(message) => Error::not_found(message),
    }
}

fn read_text(path: &str) -> Result<String, Error> {
    File::open(&Path::new(path))?.read_to_string().map_err(|error| error.context(format_args!("cannot read configuration '{path}'")))
}

fn validate_component(value: &str, desc: &str) -> Result<(), Error> {
    if value.is_empty() || value == "." || value == ".." || value.contains('/') || value.as_bytes().contains(&0) {
        return Err(Error::invalid_argument(format!("invalid {}", desc).into()));
    }

    if value.len() > 254 {
        return Err(Error::name_too_long(format!("{} is too long", desc).into()));
    }

    Ok(())
}

fn validate_app_id(id: &str) -> Result<(), Error> {
    if id.is_empty() || id.contains('/') || id.as_bytes().contains(&0) {
        return Err(Error::invalid_argument("invalid app ID".into()));
    }

    Ok(())
}

fn load_manifest(bundle: &str) -> Result<AppManifest, Error> {
    let manifest_path = format!("{bundle}/manifest.toml");
    let text = read_text(&manifest_path)?;
    parse_manifest(&text, &manifest_path).map_err(config_error)
}

fn select_entrypoint(manifest: &AppManifest, name: &str) -> Result<EntrypointMetadata, Error> {
    config_select_entrypoint(manifest, name).map_err(config_error)
}

fn validate_record(path: &str, app: &ApplicationRecord) -> Result<(), Error> {
    validate_app_id(&app.id)?;

    if app.default_entrypoint.is_empty() {
        return Err(Error::invalid_argument(format!("registry app {} has empty default entrypoint", app.id).into()));
    }

    if app.bundle.is_empty() || !app.bundle.starts_with("/Programs/") || !app.bundle.ends_with(".app") {
        return Err(Error::invalid_argument(format!("registry app {} has invalid bundle path", app.id).into()));
    }

    let manifest = load_manifest(&app.bundle)?;

    if manifest.application.id != app.id {
        return Err(Error::invalid_argument(
            format!("registry app ID {} does not match bundle manifest ID {}", app.id, manifest.application.id).into(),
        ));
    }

    if !manifest.entrypoints.contains_key(&app.default_entrypoint) {
        return Err(Error::invalid_argument(
            format!("registry app {} default entrypoint {} does not exist", app.id, app.default_entrypoint).into(),
        ));
    }

    for (alias, entrypoint) in &app.aliases {
        validate_component(alias, "application alias")?;

        if entrypoint.is_empty() {
            return Err(Error::invalid_argument(format!("alias {} in {} has empty entrypoint", alias, path).into()));
        }

        if !manifest.entrypoints.contains_key(entrypoint) {
            return Err(Error::invalid_argument(
                format!("registry alias {} in {} points to missing entrypoint {}", alias, path, entrypoint).into(),
            ));
        }
    }

    Ok(())
}

impl AppRegistry {
    pub fn load() -> Result<Self, Error> {
        let index_text = read_text(REGISTRY_INDEX)?;
        let index = parse_registry_index(&index_text).map_err(config_error)?;

        if index.version != 1 {
            return Err(Error::invalid_argument("unsupported app registry index version".into()));
        }

        let mut registry = Self { apps: BTreeMap::new(), aliases: BTreeMap::new(), skipped: Vec::new() };

        // the index itself is fatal, a single application never is
        for app_id in index.applications {
            if let Err(error) = registry.load_application(&app_id) {
                registry.skipped.push((app_id, error));
            }
        }

        Ok(registry)
    }

    /// load and register one application, leaving the registry untouched if anything is wrong with it
    fn load_application(&mut self, app_id: &str) -> Result<(), Error> {
        validate_app_id(app_id)?;

        if self.apps.contains_key(app_id) {
            return Err(Error::invalid_argument(format!("duplicate app ID {}", app_id).into()));
        }

        let path = format!("{}/{}.toml", REGISTRY_PATH, app_id);
        let text = read_text(&path)?;
        let file = parse_registry_file(&text, &path).map_err(config_error)?;

        if file.version != 1 {
            return Err(Error::invalid_argument(format!("unsupported app registry version in {}", path).into()));
        }

        let [app] = <[ApplicationRecord; 1]>::try_from(file.application)
            .map_err(|_| Error::invalid_argument(format!("registry file {} must contain exactly one application", path).into()))?;

        if app.id != app_id {
            return Err(Error::invalid_argument(format!("registry file {} contains app ID {}, expected {}", path, app.id, app_id).into()));
        }

        validate_record(&path, &app)?;

        // check every alias before inserting any, so a clash leaves nothing half-registered
        for alias in app.aliases.keys() {
            if self.aliases.contains_key(alias) || self.apps.contains_key(alias) {
                return Err(Error::invalid_argument(format!("duplicate application name or alias {}", alias).into()));
            }
        }

        for (alias, entrypoint) in &app.aliases {
            self.aliases.insert(alias.clone(), (app.id.clone(), entrypoint.clone()));
        }
        self.apps.insert(app.id.clone(), RegisteredApplication { record: app, installation: file.installation });
        Ok(())
    }

    pub fn resolve_alias(&self, alias: &str) -> Result<LaunchTarget, Error> {
        let (app_id, entrypoint) = self.aliases.get(alias).ok_or_else(|| Error::not_found("application alias was not found".into()))?;

        let app = self.apps.get(app_id).ok_or_else(|| Error::invalid_argument("application alias points to missing app".into()))?;

        Ok(LaunchTarget {
            command: alias.into(),
            app_id: app.record.id.clone(),
            bundle: app.record.bundle.clone(),
            entrypoint: entrypoint.clone(),
        })
    }

    pub fn resolve_app(&self, app_id: &str) -> Result<LaunchTarget, Error> {
        let app = self.apps.get(app_id).ok_or_else(|| Error::not_found("application was not found".into()))?;

        Ok(LaunchTarget {
            command: app_id.into(),
            app_id: app.record.id.clone(),
            bundle: app.record.bundle.clone(),
            entrypoint: app.record.default_entrypoint.clone(),
        })
    }

    pub fn resolve_target(&self, name: &str) -> Result<LaunchTarget, Error> {
        match self.resolve_alias(name) {
            Ok(target) => Ok(target),
            Err(error) if error.kind == ErrorKind::NotFound => self.resolve_app(name),
            Err(error) => Err(error),
        }
    }

    pub fn resolve(&self, name: &str) -> Result<ResolvedApplication, Error> {
        let target = self.resolve_target(name)?;
        self.resolve_target_metadata(target)
    }

    pub fn list(&self) -> Result<Vec<ResolvedApplication>, Error> {
        let mut entries = Vec::new();

        for app in self.apps.values() {
            let target = LaunchTarget {
                command: app.record.id.clone(),
                app_id: app.record.id.clone(),
                bundle: app.record.bundle.clone(),
                entrypoint: app.record.default_entrypoint.clone(),
            };

            // a bundle that broke since load shouldn't hide every other application
            match self.resolve_target_metadata(target) {
                Ok(entry) => entries.push(entry),
                Err(_) => continue,
            }
        }

        Ok(entries)
    }

    pub fn count(&self) -> usize { self.apps.len() }

    fn resolve_target_metadata(&self, target: LaunchTarget) -> Result<ResolvedApplication, Error> {
        let app_record = self.apps.get(&target.app_id).ok_or_else(|| Error::not_found("application not found".into()))?;

        let manifest = load_manifest(&target.bundle)?;
        if manifest.application.id != target.app_id {
            return Err(Error::access_denied("registry app ID does not match bundle manifest".into()));
        }

        let entrypoint = select_entrypoint(&manifest, &target.entrypoint)?;
        let inst = &app_record.installation;
        let installed_ts = DateTimeValue::from_iso_string(&inst.installed_ts).unwrap_or(DateTimeValue::EMPTY);
        let updated_ts = DateTimeValue::from_iso_string(&inst.updated_ts).unwrap_or(DateTimeValue::EMPTY);
        let version = if let Some(v) = manifest.application.version { v } else { "".into() };

        Ok(ResolvedApplication {
            command: target.command,
            app_id: target.app_id,
            version,
            bundle: target.bundle,
            entrypoint: target.entrypoint,
            binary: entrypoint.binary,
            display_name: manifest.application.name,
            installed_ts,
            updated_ts,
        })
    }

    pub fn resolve_application(&self, id: &str, entry: Option<&str>) -> Result<ResolvedApplication, Error> {
        let mut target = self.resolve_app(id)?;
        if let Some(entry) = entry {
            target.entrypoint = entry.into();
        }
        self.resolve_target_metadata(target)
    }
}
