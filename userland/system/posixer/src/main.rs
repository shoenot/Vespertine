extern crate alloc;

use alloc::collections::BTreeMap;
use core::num::NonZeroU32;

use vstd::launch_adapter::{
    ENVIRONMENT_RECORD,
    ENVIRONMENT_REQUEST,
    Environment,
    PREPARE_RECORD,
};
use vstd::packet::record::Field;
use vstd::packet::{
    ReplyWriter,
    ServicePacketReader,
    decode_request,
};
use vstd::prelude::*;

type Variables = BTreeMap<String, String>;

#[derive(Default, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct PosixConfig {
    #[serde(default)]
    defaults: Variables,

    #[serde(default)]
    applications: BTreeMap<String, Variables>,
}

const CONFIG: &str = "/Config/posix-env.toml";

fn read_config(path: &str) -> Result<PosixConfig, Error> {
    let file = match File::open(&Path::new(path)) {
        Ok(file) => file,
        Err(error) if error.kind == ErrorKind::NotFound => {
            return Ok(PosixConfig::default());
        },
        Err(error) => return Err(error),
    };

    let text = file.read_to_string()?;
    toml::from_str(&text).map_err(|error| Error::invalid_encoding(format!("invalid POSIX environment TOML: {}", error.message())))
}

fn prepare_environment(app_id: &str) -> Result<Vec<(String, String)>, Error> {
    let mut config = read_config(CONFIG).map_err(|e| e.context(format_args!("reading '{CONFIG}'")))?;
    if let Some(overrides) = config.applications.remove(app_id) {
        config.defaults.extend(overrides);
    }
    Ok(config.defaults.into_iter().collect())
}

fn main() -> std::process::ExitCode { vstd::proc::finish(run()) }

fn run() -> Result<(), Error> {
    let source = Socket::borrow_handle(env::source());
    let sink = Socket::borrow_handle(env::sink());
    let mut replies = ReplyWriter::new(&sink);
    let mut packets = ServicePacketReader::service();
    while let Some(frame) = packets.read_packet(&source)? {
        let request = decode_request(frame.as_ref())?;
        match prepare(request.operation, request.arguments) {
            Ok(value) => {
                replies.describe(ENVIRONMENT_RECORD)?;
                replies.success(request.id, &value)?;
            },
            Err(error) => {
                let message = error.to_string();
                replies.failure(
                    request.id,
                    NonZeroU32::MIN,
                    if message.len() <= 1024 { &message } else { "launch adapter failed while preparing the environment" },
                )?;
            },
        }
    }
    Ok(())
}

// never retain a caller's overrides, reread configured defaults on demand
fn prepare(operation: u32, arguments: &[u8]) -> Result<Vec<u8>, Error> {
    if operation != ENVIRONMENT_REQUEST {
        return Err(Error::invalid_argument("unknown adapter operation".into()));
    }
    let fields = PREPARE_RECORD.decode_argument(arguments)?;
    let [Field::Text(app_id), Field::Text(user), Field::Text(home), Field::Bytes(data)] = fields.as_slice() else {
        return Err(Error::invalid_encoding("invalid adapter request".into()));
    };

    // empty selects configured defaults, mode 1 replaces them with name=value entries
    let mut vars: Variables = match *data {
        [] => prepare_environment(app_id)?.into_iter().collect(),
        [1, entries @ ..] if entries.is_empty() || entries.last() == Some(&0) => {
            let text = core::str::from_utf8(entries).map_err(|_| Error::invalid_encoding("invalid environment".into()))?;
            let mut vars = Variables::new();
            for entry in text.split_terminator('\0') {
                let (key, value) = entry
                    .split_once('=')
                    .filter(|(key, _)| !key.is_empty())
                    .ok_or_else(|| Error::invalid_argument("invalid environment entry".into()))?;
                vars.insert(key.into(), value.into());
            }
            vars
        },
        _ => return Err(Error::invalid_argument("invalid environment mode or terminator".into())),
    };

    vars.retain(|name, _| !name.starts_with("LD_"));
    vars.insert("HOME".into(), String::from(*home));
    vars.insert("USER".into(), String::from(*user));
    vars.insert("LOGNAME".into(), String::from(*user));
    Environment(vars.into_iter().collect()).encode()
}
