use std::fs::{
    self,
    File,
};
use std::io::Write;

use vconfig::services::{
    ServicePolicy,
    parse_service_policy,
    render_service_policy,
};
use vstd::{
    Error,
    ErrorKind,
    StdResult,
};

use crate::definition::invalid;

const POLICY: &str = "/System/Policy/Services.toml";

pub fn load() -> StdResult<ServicePolicy> {
    match fs::read_to_string(POLICY).map_err(Error::from) {
        Err(error) if error.kind == ErrorKind::NotFound => Ok(ServicePolicy::default()),
        text => parse_service_policy(&text?, POLICY).map_err(invalid),
    }
}

pub fn set(name: &str, enabled: bool) -> StdResult<()> {
    let mut policy = load()?;
    if policy.enabled.insert(name.into(), enabled) == Some(enabled) {
        return Ok(());
    }
    let text = render_service_policy(&policy).map_err(invalid)?;
    replace(&text).map_err(|error| error.context(format_args!("writing {POLICY}")))
}

fn replace(text: &str) -> StdResult<()> {
    let staged = format!("{POLICY}.new");
    let mut file = File::create(&staged)?;
    file.write_all(text.as_bytes())?;
    file.sync_all()?;
    Ok(fs::rename(&staged, POLICY)?)
}
