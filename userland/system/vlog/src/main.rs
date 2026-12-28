use std::collections::BTreeMap;
use std::collections::btree_map::Entry;
use std::fmt::Write as _;
use std::fs::{
    self,
    File,
};
use std::io::Write as _;
use std::time::{
    Duration,
    SystemTime,
    UNIX_EPOCH,
};

use vespertine_abi::tag::CAP_LOG_READER;
use vespertine_abi::{
    LogHeader,
    LogRecord,
};
use vespertine_common::datetime::epoch_to_datetime;
use vstd::Write;
use vstd::fs::resolve;
use vstd::prelude::*;
use vstd::time::get_monotonic_time;
use vsys::{
    NO_DEADLINE,
    sys_take,
};

const LOG_BOOT_ROOT: &str = "/System/Logs/Boots";
const RETAIN_BOOT_COUNT: usize = 8;
const BATCH: usize = 16;

fn open_log(path: &str) -> Result<File, Error> {
    File::options()
        .append(true)
        .create(true)
        .open(path)
        .map_err(|error| Error::from(error).context(format_args!("cannot open log '{path}'")))
}

fn open_serial_sink() -> Result<Socket, Error> {
    let handle = resolve("/Devices/Serial", AccessRights::WRITE).map_err(|e| e.context("opening the serial sink"))?;
    Ok(Socket::from_handle(handle))
}

fn main() -> std::process::ExitCode { vstd::proc::finish(run()) }

fn run() -> Result<(), Error> {
    println!("vlog starting");
    let reader = env::capability(CAP_LOG_READER).ok_or_else(|| Error::not_found("missing the log reader capability".into()))?;
    let boot = boot_time()?;
    let boot_id = boot_id(boot);
    let boot_dir = format!("{}/{}", LOG_BOOT_ROOT, boot_id);
    let process_dir = format!("{}/processes", boot_dir);

    fs::create_dir_all(&process_dir)
        .map_err(|error| Error::from(error).context(format_args!("cannot create '{process_dir}'")))?;
    prune_old_boots()?;

    let mut index = open_log(&format!("{}/index.vlog", boot_dir))?;
    let mut processes = BTreeMap::<String, File>::new();

    println!("vlog online: {}", boot_id);

    let mut serial = match open_serial_sink() {
        Ok(sink) => Some(sink),
        Err(e) => {
            println!("[WARN] [vlog] Could not open serial device: {:?}", e);
            None
        },
    };

    vstd::ready::announce()?;

    let mut records = vec![LogRecord::zeroed(); BATCH];
    let mut unsaved = 0;
    loop {
        let count = sys_take(reader.id, &mut records, NO_DEADLINE)?;
        for record in &records[..count] {
            let name = String::from_utf8_lossy(record.name());
            unsaved += record.header.dropped;

            let line = build_record(boot, record, &name, unsaved);
            let path = format!("{}/{}-{}.vlog", process_dir, record.header.pid, sanitize_name(&name));
            match save(&mut index, &mut processes, path, line.as_bytes()) {
                Ok(()) => unsaved = 0,
                Err(error) => {
                    if unsaved == record.header.dropped {
                        println!("[WARN] [vlog] Could not save logs: {error:?}");
                    }
                    unsaved += 1;
                },
            }

            if let Some(sink) = serial.as_ref()
                && let Err(e) = sink.write_all(serial_line(record, &name).as_bytes())
            {
                println!("[WARN] [vlog] Serial mirror stopped: {:?}", e);
                serial = None;
            }
        }
    }
}

fn save(index: &mut File, processes: &mut BTreeMap<String, File>, path: String, line: &[u8]) -> Result<(), Error> {
    index.write_all(line)?;
    let file = match processes.entry(path) {
        Entry::Occupied(entry) => entry.into_mut(),
        Entry::Vacant(entry) => {
            let file = open_log(entry.key())?;
            entry.insert(file)
        },
    };
    file.write_all(line)?;
    Ok(())
}

fn serial_line(record: &LogRecord, name: &str) -> String {
    let LogHeader { uptime_ns, level, pid, dropped, .. } = record.header;
    let level = level.as_str();
    let name = name.escape_debug();
    let message = String::from_utf8_lossy(record.message());
    let message = message.trim_end_matches(['\r', '\n']).escape_debug();
    let lost = if dropped == 0 { String::new() } else { format!("[{dropped} records lost]\r\n") };
    format!("{lost}[{uptime_ns}][{level}] [{name} (PID: {pid})] {message}\r\n")
}

fn push_json_string(dst: &mut String, value: &str) {
    let _ = dst.write_char('"');
    push_json_escaped(dst, value.as_bytes());
    let _ = dst.write_char('"');
}

fn push_json_bytes(dst: &mut String, value: &[u8]) {
    let _ = dst.write_char('"');
    push_json_escaped(dst, value);
    let _ = dst.write_char('"');
}

fn push_json_escaped(dst: &mut String, value: &[u8]) {
    for byte in value {
        match *byte {
            b'"' => {
                let _ = dst.write_str("\\\"");
            },
            b'\\' => {
                let _ = dst.write_str("\\\\");
            },
            b'\n' => {
                let _ = dst.write_str("\\n");
            },
            b'\r' => {
                let _ = dst.write_str("\\r");
            },
            b'\t' => {
                let _ = dst.write_str("\\t");
            },
            0x20..=0x7e => {
                let _ = dst.write_char(*byte as char);
            },
            _ => {
                let _ = write!(dst, "\\u{:04x}", *byte);
            },
        }
    }
}

fn since_epoch() -> Duration { SystemTime::now().duration_since(UNIX_EPOCH).expect("clock is before 1970") }

fn build_record(boot: Duration, record: &LogRecord, name: &str, dropped: u64) -> String {
    let LogHeader { uptime_ns, pid, user, level, .. } = record.header;
    let time = boot + Duration::from_nanos(uptime_ns);
    let (ts_sec, ts_nsec) = (time.as_secs(), time.subsec_nanos());
    let mut line = format!("{{\"ts_sec\":{ts_sec},\"ts_nsec\":{ts_nsec},\"pid\":{pid},\"user\":{},\"process\":", user.0);
    push_json_string(&mut line, name);
    line.push_str(&format!(",\"level\":\"{}\",\"dropped\":{dropped},\"message\":", level.as_str()));
    push_json_bytes(&mut line, record.message());
    line.push_str("}\n");
    line
}

/// read uptime first, so the difference never lands in the second before boot
fn boot_time() -> Result<Duration, Error> {
    let uptime = Duration::from_nanos(get_monotonic_time()? as u64);
    Ok(since_epoch().saturating_sub(uptime))
}

fn boot_id(boot: Duration) -> String {
    let dt = epoch_to_datetime(boot.as_secs() as i64);
    format!("{:04}-{:02}-{:02}_{:02}-{:02}-{:02}", dt.year, dt.month, dt.day, dt.hour, dt.minute, dt.second)
}

fn prune_old_boots() -> Result<(), Error> {
    let context = |error| Error::from(error).context(format_args!("cannot list '{LOG_BOOT_ROOT}'"));

    let mut boots = Vec::new();
    for entry in fs::read_dir(LOG_BOOT_ROOT).map_err(context)? {
        boots.push(entry.map_err(context)?.path());
    }
    boots.sort();

    for old in &boots[..boots.len().saturating_sub(RETAIN_BOOT_COUNT)] {
        if let Err(error) = fs::remove_dir_all(old) {
            println!("[WARN] [vlog] Could not remove old logs in '{}': {error}", old.display());
        }
    }
    Ok(())
}

fn sanitize_name(name: &str) -> String {
    let mut out = String::new();

    for ch in name.chars() {
        match ch {
            'a'..='z' | 'A'..='Z' | '0'..='9' | '-' | '_' | '.' => out.push(ch),
            _ => out.push('_'),
        }
    }

    if out.is_empty() {
        out.push_str("unknown");
    }
    out
}
