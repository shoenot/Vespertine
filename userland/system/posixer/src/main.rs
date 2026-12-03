#![no_std]
#![no_main]

extern crate alloc;

use alloc::collections::BTreeMap;
use core::num::NonZeroU32;

use vstd::Process;
use vstd::auth::AuthClient;
use vstd::launch_adapter::{
    ENVIRONMENT_RECORD,
    ENVIRONMENT_REQUEST,
    Environment,
    MAX_APP_ID,
};
use vstd::packet::types::string::decode_text;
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
    let user = Process::info_from_handle(env::self_handle())?.user;
    let account = AuthClient::connect()?.lookup_id(user)?;
    let path = format!("{}/Config/posix-env.toml", account.user_root);

    let mut config = read_config(&path).map_err(|e| e.context(format_args!("reading '{path}'")))?;

    if let Some(overrides) = config.applications.remove(app_id) {
        config.defaults.extend(overrides);
    }
    Ok(config.defaults.into_iter().collect())
}

#[vapp::main]
fn main() -> Result<(), Error> {
    let source = Socket::borrow_handle(env::source());
    let sink = Socket::borrow_handle(env::sink());
    let mut replies = ReplyWriter::new(&sink);
    let mut packets = ServicePacketReader::service();
    let Some(frame) = packets.read_packet(&source)? else { return Ok(()) };
    let request = decode_request(frame.as_ref())?;
    let result = (|| {
        if request.operation != ENVIRONMENT_REQUEST {
            return Err(Error::invalid_argument("unknown adapter operation".into()));
        }
        let app_id = decode_text(request.arguments, MAX_APP_ID)?;
        Environment(prepare_environment(&app_id)?).encode()
    })();
    match result {
        Ok(value) => {
            replies.describe(ENVIRONMENT_RECORD)?;
            replies.success(request.id, &value)
        },
        Err(error) => {
            let message = error.to_string();
            replies.failure(
                request.id,
                NonZeroU32::MIN,
                if message.len() <= 1024 { &message } else { "launch adapter failed while preparing the environment" },
            )
        },
    }
}
