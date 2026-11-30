use alloc::collections::btree_map::BTreeMap;

use vespertine_abi::typed::{
    FileSizeValue,
    UserValue,
    ValueType,
};
use vespertine_abi::{
    ProcInfo,
    UserID,
};
use vcli::args::{Command, Opt};
use vstd::auth::AuthClient;
use vstd::list_processes;
use vstd::prelude::*;
use vstd::system::SystemInformation;
use vstd::typed::{user_value, write_help};

pub const SYS_PROCS_LIST_SCHEMA: u64 = 1;
pub const SYS_INFO_SCHEMA: u64 = 2;

pub fn procs(args: &[String]) -> Result<(), Error> {
    let matches = Command::new("procs").parse(args).map_err(Error::from)?;

    if matches.flag("help") {
        println!("usage: sys procs");
        return Ok(());
    }

    if matches.positional_count() > 0 {
        return Err(Error::invalid_argument("usage: sys procs".into()));
    }

    let entries = list_processes()?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| error.context("cannot read process listing"))?;
    let users = resolve_users(&entries)?;

    let mut out = RecordStream::typed_default_out(
        SYS_PROCS_LIST_SCHEMA,
        &[
            ("pid", ValueType::Integer),
            ("name", ValueType::String),
            ("user", ValueType::User),
            ("state", ValueType::String),
            ("threads", ValueType::Integer),
            ("memory", ValueType::FileSize),
            ("reason", ValueType::Integer),
            ("code", ValueType::Integer),
            ("detail", ValueType::Integer),
        ],
        &["pid", "name", "state"],
    )?;
    out.list_intent()?;
    out.table(&["pid", "name", "user", "state", "threads", "memory", "reason", "code", "detail"])?;

    for entry in entries {
        let user = users.get(&entry.user.0).copied().unwrap_or_else(|| user_value(entry.user.0));
        out.row_values(&[
            TypedValue::Integer(entry.pid as i128),
            TypedValue::String(entry.name().into()),
            TypedValue::User(user),
            TypedValue::String(entry.short_status().into()),
            TypedValue::Integer(entry.active_threads as i128),
            TypedValue::FileSize(FileSizeValue { bytes: entry.memory_usage as i128, block_size: 0, blocks: 0, flags: 0, reserved: 0 }),
            TypedValue::Integer(entry.term_reason as i128),
            TypedValue::Integer(entry.term_code as i128),
            TypedValue::Integer(entry.term_detail as i128),
        ])?;
    }

    out.finish()?;
;

    Ok(())
}

pub fn sysinfo(args: &[String]) -> Result<(), Error> {
    const INFO_OPTIONS: &[Opt] = &[];
    let matches = Command::new("info")
        .options(INFO_OPTIONS)
        .parse(args)
        .map_err(Error::from)?;

    if matches.flag("help") {
        return write_help("usage: sys info");
    }
    if matches.positional_count() > 0 {
        return Err(Error::invalid_argument("usage: sys info".into()));
    }

    let info = SystemInformation::snapshot()?;

    let values = [
        snapshot_text(&info.kernel_name, info.kernel_name_len)?,
        snapshot_text(&info.kernel_version, info.kernel_version_len)?,
        snapshot_text(&info.kernel_commit, info.kernel_commit_len)?,
        snapshot_text(&info.architecture, info.architecture_len)?,
        snapshot_text(&info.cpu_model, info.cpu_model_len)?,
        TypedValue::Integer(i128::from(info.online_logical_cpus)),
        TypedValue::Integer(i128::from(info.uptime_ns)),
    ];

    let mut out = RecordStream::typed_default_out(
        SYS_INFO_SCHEMA,
        &[
            ("kernel", ValueType::String),
            ("kernel_version", ValueType::String),
            ("kernel_commit", ValueType::String),
            ("architecture", ValueType::String),
            ("cpu_model", ValueType::String),
            ("logical_cpus", ValueType::Integer),
            ("uptime_ns", ValueType::Integer),
        ],
        &["kernel", "kernel_version", "architecture"],
    )?;
    out.details(&[
        "kernel",
        "kernel_version",
        "kernel_commit",
        "architecture",
        "cpu_model",
        "logical_cpus",
        "uptime_ns",
    ])?;
    out.details_intent()?;
    out.row_values(&values)?;
    out.finish()
}

fn resolve_users(entries: &[ProcInfo]) -> Result<BTreeMap<u32, UserValue>, Error> {
    let mut users = BTreeMap::new();
    for entry in entries {
        if users.contains_key(&entry.user.0) {
            continue;
        }
        users.insert(entry.user.0, user_value(entry.user.0));
    }

    let mut auth = AuthClient::connect()?;

    for user_id in users.keys().copied().collect::<Vec<_>>() {
        let account = auth.lookup_id(UserID(user_id))?;
        users.insert(user_id, account.user);
    }
    Ok(users)
}


fn snapshot_text(bytes: &[u8], len: u32) -> Result<TypedValue, Error> {
    let bytes = bytes.get(..len as usize).ok_or_else(|| Error::invalid_encoding("invalid system snapshot field length".into()))?;
    let text = core::str::from_utf8(bytes).map_err(|_| Error::invalid_encoding("invalid UTF-8 in system snapshot".into()))?;
    Ok(TypedValue::String(text.into()))
}
