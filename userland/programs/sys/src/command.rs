use alloc::collections::btree_map::{
    BTreeMap,
    Entry,
};
use alloc::format;

use vespertine_abi::packet::TYPE_FIRST_RECORD;
use vstd::auth::AuthClient;
use vstd::packet::record::{
    FILESIZE, Field, NUMBER, TEXT,
};
use vstd::packet::{
    PacketOutput,
    RecordDescriptor,
};
use vstd::socket::Socket;
use vstd::system::SystemInformation;
use vstd::typed::{UserValue, FileSizeValue};
use vstd::{
    Error,
    list_processes,
};

const SYSTEM_INFO: RecordDescriptor = RecordDescriptor {
    id: TYPE_FIRST_RECORD,
    name: "vespertine.sys.SystemInfo",
    version: 1,
    fields: &[
        ("kernel", TEXT),
        ("kernel_version", TEXT),
        ("kernel_commit", TEXT),
        ("architecture", TEXT),
        ("cpu_model", TEXT),
        ("logical_cpus", NUMBER),
        ("uptime_ns", NUMBER),
        ("managed_memory_bytes", FILESIZE),
        ("free_memory_bytes", FILESIZE),
        ("root_total_bytes", FILESIZE),
        ("root_used_bytes", FILESIZE),
    ],
};

const PROCESS: RecordDescriptor = RecordDescriptor {
    id: TYPE_FIRST_RECORD + 1,
    name: "vespertine.sys.Process",
    version: 1,
    fields: &[
        ("pid", NUMBER),
        ("name", TEXT),
        ("user_id", NUMBER),
        ("user_name", TEXT),
        ("user_display_name", TEXT),
        ("user_first_name", TEXT),
        ("user_last_name", TEXT),
        ("state", TEXT),
        ("threads", NUMBER),
        ("memory_bytes", FILESIZE),
        ("reason", NUMBER),
        ("code", NUMBER),
        ("detail", NUMBER),
    ],
};

pub fn info(out: &mut PacketOutput<Socket>) -> Result<(), Error> {
    let info = SystemInformation::snapshot()?;
    let mut rows = out.records(SYSTEM_INFO)?;

    rows.row(
        &[
            Field::Text(text(&info.kernel_name, info.kernel_name_len as usize)?),
            Field::Text(text(&info.kernel_version, info.kernel_version_len as usize)?),
            Field::Text(text(&info.kernel_commit, info.kernel_commit_len as usize)?),
            Field::Text(text(&info.architecture, info.architecture_len as usize)?),
            Field::Text(text(&info.cpu_model, info.cpu_model_len as usize)?),
            Field::Number(u64::from(info.online_logical_cpus)),
            Field::Number(info.uptime_ns),
            Field::FileSize(FileSizeValue { bytes: info.managed_memory_bytes as i128 }),
            Field::FileSize(FileSizeValue { bytes: info.free_memory_bytes as i128 }),
            Field::FileSize(FileSizeValue { bytes: info.total_root_bytes as i128 }),
            Field::FileSize(FileSizeValue { bytes: info.used_root_bytes as i128 }),
        ],
        || None,
    )
}

pub fn procs(out: &mut PacketOutput<Socket>) -> Result<(), Error> {
    let entries = list_processes()?;
    let mut auth = AuthClient::connect()?;
    let mut users: BTreeMap<u16, UserValue> = BTreeMap::new();
    let mut rows = out.records(PROCESS)?;

    for entry in entries {
        let entry = entry.map_err(|e| e.context("reading process listing"))?;
        let user = match users.entry(entry.user.0) {
            Entry::Occupied(slot) => slot.into_mut(),
            Entry::Vacant(slot) => {
                let account = auth.lookup_id(entry.user)?;
                slot.insert(account.user)
            },
        };
        let name = entry.name();
        let status = entry.short_status();

        rows.row(
            &[
                Field::Number(entry.pid as u64),
                Field::Text(name),
                Field::Number(u64::from(entry.user.0)),
                Field::Text(user.name()),
                Field::Text(user.display_name()),
                Field::Text(user.first_name()),
                Field::Text(user.last_name()),
                Field::Text(status),
                Field::Number(entry.active_threads as u64),
                Field::FileSize(FileSizeValue { bytes: entry.memory_usage as i128 }),
                Field::Number(entry.term_reason as u64),
                Field::Number(u64::from(entry.term_code)),
                Field::Number(entry.term_detail as u64),
            ],
            || Some(format!("{:>5}  {:<20}  {status}", entry.pid, name)),
        )?
    }

    Ok(())
}

fn text(bytes: &[u8], len: usize) -> Result<&str, Error> {
    let bytes = bytes.get(..len).ok_or_else(|| Error::invalid_encoding("invalid text field length".into()))?;
    str::from_utf8(bytes).map_err(|_| Error::invalid_encoding("invalid UTF-8 in text field".into()))
}
