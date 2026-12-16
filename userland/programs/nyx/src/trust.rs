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
use vstd::fs::{
    self,
    EntryKind,
};
use vstd::packet::record::{
    Field,
    TEXT,
};
use vstd::packet::{
    PacketOutput,
    RecordDescriptor,
};
use vstd::prelude::*;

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
    for entry in Dir::open(&Path::new(PROGRAMS))?.list()? {
        let entry = entry?;
        if matches!(entry.kind, EntryKind::Directory) && entry.name.ends_with(".app") {
            bundles.push(format!("{PROGRAMS}/{}", entry.name));
        }
    }
    bundles.sort();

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

fn trust(bundle: &str) -> Result<Option<(String, String, bool)>, Error> {
    let manifest_path = format!("{bundle}/manifest.toml");
    let manifest =
        File::open(&Path::new(&manifest_path))?.read_to_string().map_err(|e| e.context(format_args!("cannot read '{manifest_path}'")))?;
    let Some(policy) = unsafe_policy(&manifest, &manifest_path).map_err(config_error)? else { return Ok(None) };

    let path = format!("{POLICY_APPS}/{}.toml", policy.app);
    let current = match File::open(&Path::new(&path)) {
        Ok(file) => Some(file.read_to_string().map_err(|e| e.context(format_args!("cannot read '{path}'")))?),
        Err(error) if error.kind == ErrorKind::NotFound => None,
        Err(error) => return Err(error),
    };
    if current.as_deref() == Some(policy.text.as_str()) {
        return Ok(Some((policy.app, path, false)));
    }

    replace(&path, policy.text.as_bytes())?;
    Ok(Some((policy.app, path, true)))
}

fn replace(path: &str, bytes: &[u8]) -> Result<(), Error> {
    let temporary_name = format!("{path}.new");
    let temporary = Path::new(&temporary_name);
    match fs::remove_file(&temporary) {
        Err(error) if error.kind != ErrorKind::NotFound => return Err(error),
        _ => {},
    }

    let file = File::create(&temporary)?;
    file.write_all(bytes).map_err(|e| e.context(format_args!("cannot write '{temporary_name}'")))?;
    file.sync().map_err(|e| e.context(format_args!("cannot sync '{temporary_name}'")))?;
    drop(file);
    fs::rename(&temporary, &Path::new(path))
}
