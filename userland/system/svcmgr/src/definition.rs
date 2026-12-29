use std::fs;

use vconfig::ConfigError;
use vconfig::manifest::validate_component;
use vconfig::programs::bundle_path;
use vconfig::services::{
    RestartPolicy,
    ServiceDefinition,
    parse_definition,
};
use vstd::log::SystemLog;
use vstd::{
    Error,
    ErrorKind,
    StdResult,
};
use vsystem::service::MAX_SERVICE_NAME;

use crate::report_error;

const BUNDLES: &str = "/System/Core";
const MAX_SERVICES: usize = 32;

pub struct Definition {
    pub name: String,
    pub publishes: Option<String>,
    pub required: bool,
    pub restart: RestartPolicy,
}

pub fn invalid(error: ConfigError) -> Error { Error::invalid_encoding(error.to_string()) }

impl Definition {
    fn load(name: &str) -> StdResult<Option<Self>> {
        let path = format!("{}/service.toml", bundle_path(name));
        match fs::read_to_string(&path).map_err(Error::from) {
            Err(error) if error.kind == ErrorKind::NotFound => Ok(None),
            text => Self::new(name, parse_definition(&text?, &path).map_err(invalid)?).map(Some),
        }
    }

    fn new(name: &str, definition: ServiceDefinition) -> StdResult<Self> {
        let ServiceDefinition { publishes, required, restart } = definition;
        if name.len() > MAX_SERVICE_NAME {
            return Err(Error::name_too_long(format!("service name is over {MAX_SERVICE_NAME} bytes")));
        }
        if let Some(published) = &publishes {
            validate_component(published, "published name").map_err(invalid)?;
        }
        Ok(Self { name: name.into(), publishes, required, restart })
    }
}

pub fn load_all(log: &SystemLog) -> StdResult<Vec<Definition>> {
    let mut names = bundle_names().map_err(|error| error.context(format_args!("listing {BUNDLES}")))?;
    names.sort();

    let definitions: Vec<_> = names
        .iter()
        .filter_map(|name| {
            Definition::load(name).unwrap_or_else(|error| {
                report_error(log, &format!("skipping {name}"), &error);
                None
            })
        })
        .collect();
    if definitions.len() > MAX_SERVICES {
        return Err(Error::invalid_argument(format!("{BUNDLES} holds more than {MAX_SERVICES} services")));
    }
    Ok(definitions)
}

fn bundle_names() -> StdResult<Vec<String>> {
    let mut names = Vec::new();
    for entry in fs::read_dir(BUNDLES)? {
        if let Some(name) = entry?.file_name().to_str().and_then(|file| file.strip_suffix(".sys")) {
            names.push(name.into());
        }
    }
    Ok(names)
}
