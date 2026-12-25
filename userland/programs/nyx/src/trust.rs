use libnyx::commit::replace;
use libnyx::fs::{
    Kind,
    PackageFs,
};
use libnyx::policy::{
    POLICY_APPS,
    unsafe_policy,
};
use vcli::args::{
    Command,
    Opt,
};
use vconfig::ConfigError;
use vespertine_abi::packet::TYPE_FIRST_RECORD;
use vstd::packet::record::{
    Field,
    TEXT,
};
use vstd::packet::{
    PacketOutput,
    RecordDescriptor,
};
use vstd::prelude::*;

use crate::fs::{
    pkg_error,
    system,
};

const PROGRAMS: &str = "/Programs";

const OPTIONS: &[Opt] = &[Opt::flag("help", Some('h'), Some("help"))];

const TRUSTED: RecordDescriptor = RecordDescriptor {
    id: TYPE_FIRST_RECORD + 2,
    name: "vespertine.nyx.TrustedApplication",
    version: 1,
    fields: &[("app_id", TEXT), ("bundle", TEXT), ("policy", TEXT), ("result", TEXT)],
};

fn config_error(error: ConfigError) -> Error {
    match error {
        ConfigError::Invalid(message) => Error::invalid_argument(message),
        ConfigError::Parse(message) => Error::invalid_encoding(message),
        ConfigError::NotFound(message) => Error::not_found(message),
    }
}

pub fn trust_unsafe(out: &mut PacketOutput<Socket>, args: &[String]) -> Result<(), Error> {
    const USAGE: &str = "usage: nyx trust-unsafe\n\
        approves installed manifests except unrestricted launchers. development only";
    let matches = Command::new("trust-unsafe").options(OPTIONS).parse(args).map_err(Error::from)?;

    if matches.flag("help") {
        return out.emit_text(USAGE);
    }
    if matches.positional_count() != 0 {
        return Err(Error::invalid_argument(USAGE.into()));
    }

    let mut bundles = Vec::new();
    for name in system().list(PROGRAMS).map_err(pkg_error)? {
        let path = format!("{PROGRAMS}/{name}");
        if name.ends_with(".app") && system().kind(&path).map_err(pkg_error)? == Some(Kind::Dir) {
            bundles.push(path);
        }
    }

    let mut failed = 0;
    let mut rows = out.records(TRUSTED)?;
    for bundle in &bundles {
        match trust(bundle) {
            Ok(Some((app, policy, written))) => {
                let result = if written { "written" } else { "unchanged" };
                rows.row(&[Field::Text(&app), Field::Text(bundle), Field::Text(&policy), Field::Text(result)], || None)?;
            },
            Ok(None) => {
                rows.row(&[Field::Text(""), Field::Text(bundle), Field::Text(""), Field::Text("manual policy")], || None)?;
            },
            Err(error) => {
                failed += 1;
                let message = error.to_string();
                rows.row(&[Field::Text(""), Field::Text(bundle), Field::Text(""), Field::Text(&message)], || None)?;
            },
        }
    }

    if failed > 0 {
        return Err(Error::invalid_argument(format!("{failed} of {} bundles could not be trusted", bundles.len())));
    }
    Ok(())
}

fn read_text(path: &str) -> Result<String, Error> {
    let bytes = system().read(path).map_err(pkg_error)?;
    String::from_utf8(bytes).map_err(|_| Error::invalid_encoding(format!("{path} is not UTF-8")))
}

fn trust(bundle: &str) -> Result<Option<(String, String, bool)>, Error> {
    let manifest_path = format!("{bundle}/manifest.toml");
    let Some(policy) = unsafe_policy(&read_text(&manifest_path)?, &manifest_path).map_err(config_error)? else { return Ok(None) };

    let path = format!("{POLICY_APPS}/{}.toml", policy.app);
    let exists = system().kind(&path).map_err(pkg_error)?.is_some();
    if exists && read_text(&path)? == policy.text {
        return Ok(Some((policy.app, path, false)));
    }

    replace(&system(), &path, policy.text.as_bytes()).map_err(pkg_error)?;
    Ok(Some((policy.app, path, true)))
}
