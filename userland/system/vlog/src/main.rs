use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::str;
use std::task::Poll;

use vespertine_abi::tag::{
    CAP_LOGGER,
    CAP_SERVICE_PUBLISH,
};
use vespertine_abi::{
    MAX_LOG_PAYLOAD_BYTES,
    ProcInfo,
};
use vespertine_common::datetime::epoch_to_datetime;
use vstd::fs::{
    link_object,
    resolve,
};
use vstd::log::LogMessage;
use vstd::packet::ServicePacketReader;
use vstd::portal::create_portal;
use vstd::prelude::*;
use vstd::proc::Waiter;
use vstd::time::get_monotonic_time;
use vstd::{
    Process,
    Write,
};
use vsys::sys_close;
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

const LOG_ROOT: &str = "/System/Logs";
const LOG_BOOT_ROOT: &str = "/System/Logs/Boots";
const RETAIN_BOOT_COUNT: usize = 8;

fn publish_log() -> Result<Socket, Error> {
    let publisher =
        env::capability(CAP_SERVICE_PUBLISH).ok_or_else(|| Error::access_denied("vlog requires a service publication handle".into()))?;

    let (portal, accept) = create_portal(CAP_LOGGER, AccessRights::WRITE)?;
    let linked = link_object(publisher.id, "Log", portal.handle());
    vstd::ready::announce()?;
    drop(portal);
    linked.map_err(|e| e.context("publishing /Services/Log"))?;
    Ok(accept)
}

struct Client {
    socket: Socket,
    caller: ProcInfo,
    reader: ServicePacketReader,
}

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
    let boot_id = boot_id();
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

    let accept = publish_log()?;
    let mut clients = Vec::<Client>::new();

    loop {
        let mut waiter = Waiter::new().readable(accept.handle());
        for client in &clients {
            waiter = waiter.readable(client.socket.handle());
        }
        waiter.wait()?;

        for i in (0..clients.len()).rev() {
            if !waiter.ready(i + 1) {
                continue;
            }

            let client = &mut clients[i];
            let frame = client.reader.poll_packet(&client.socket.try_reader(), |error| error.is_would_block());
            match frame {
                Ok(Poll::Pending) => {},
                Ok(Poll::Ready(Some(frame))) => {
                    let Ok(LogMessage { level, message }) = LogMessage::decode(frame.kind, &frame.payload) else {
                        clients.swap_remove(i);
                        continue;
                    };
                    let monotonic_time = get_monotonic_time()?;
                    let levelstr = level.as_str();
                    let record = build_record(&client.caller, levelstr, message);

                    index.write_all(record.as_bytes())?;

                    let path = format!("{}/{}-{}.vlog", process_dir, client.caller.pid, sanitize_name(client.caller.name()),);
                    if !processes.contains_key(&path) {
                        let file = open_log(&path)?;
                        processes.insert(path.clone(), file);
                    }
                    if let Some(file) = processes.get_mut(&path) {
                        file.write_all(record.as_bytes())?;
                    }

                    if let Some(sink) = serial.as_ref() {
                        let name = client.caller.name().escape_debug();
                        let pid = client.caller.pid;
                        let message = String::from_utf8_lossy(message);
                        let message = message.trim_end_matches(['\r', '\n']).escape_debug();
                        let line = format!("[{monotonic_time}][{levelstr}] [{name} (PID: {pid})] {message}\r\n");

                        if let Err(e) = sink.write_all(line.as_bytes()) {
                            println!("[WARN] [vlog] Serial mirror stopped: {:?}", e);
                            serial = None;
                        }
                    }
                },
                Ok(Poll::Ready(None)) | Err(_) => {
                    clients.swap_remove(i);
                },
            }
        }

        if waiter.ready(0) {
            let mut bytes = [0u8; 8];
            accept.read_exact(&mut bytes)?;
            let session = HandleID(u32::from_le_bytes(bytes[..4].try_into().unwrap()) as usize);
            let process = HandleID(u32::from_le_bytes(bytes[4..].try_into().unwrap()) as usize);

            let socket = Socket::from_handle(session);
            let process = Process::from_handle(process);

            if clients.len() < 63 &&
                let Ok(caller) = process.info()
            {
                clients.push(Client { socket, caller, reader: ServicePacketReader::new(MAX_LOG_PAYLOAD_BYTES) });
            }
        }
    }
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

fn build_record(caller: &ProcInfo, level: &str, message: &[u8]) -> String {
    let now = since_epoch();
    let (ts_sec, ts_nsec) = (now.as_secs(), now.subsec_nanos());
    let mut record = format!("{{\"ts_sec\":{ts_sec},\"ts_nsec\":{ts_nsec},\"pid\":{},\"user\":{},\"process\":", caller.pid, caller.user.0,);
    push_json_string(&mut record, caller.name());
    record.push_str(&format!(",\"level\":\"{level}\",\"dropped\":0,\"message\":"));
    push_json_bytes(&mut record, message);
    record.push_str("}\n");
    record
}

fn boot_id() -> String {
    let dt = epoch_to_datetime(since_epoch().as_secs() as i64);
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
