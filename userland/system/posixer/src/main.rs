#![no_std]
#![no_main]

extern crate alloc;

use alloc::collections::BTreeMap;
use vstd::Process;
use vstd::auth::AuthClient;
use vstd::launch_adapter::{send_environment, send_environment_error};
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
    toml::from_str(&text).map_err(|error| {
        Error::invalid_encoding(format!("invalid POSIX environment TOML: {}", error.message()))
    })
}

fn prepare_environment() -> Result<Vec<(String, String)>, Error> {
    let user = Process::info_from_handle(env::self_handle())?.user;
    let account = AuthClient::connect()?.lookup_id(user)?;
    let path = format!("{}/Config/posix-env.toml", account.user_root);

    let args = env::args();
    let app_id = args.get(1).ok_or_else(|| Error::invalid_argument("missing target app ID".into()))?;
    let mut config = read_config(&path).map_err(|e| e.context(format_args!("reading '{path}'")))?;

    if let Some(overrides) = config.applications.remove(app_id) {
        config.defaults.extend(overrides);
    }
    Ok(config.defaults.into_iter().collect())
}

#[vapp::main]
fn main() {
    let reply = Socket::borrow_handle(env::sink());

    let result = prepare_environment()
        .and_then(|entries| send_environment(&reply, &entries));

    if let Err(error) = result {
        let _ = send_environment_error(&reply, &error.to_string());
    }
}
