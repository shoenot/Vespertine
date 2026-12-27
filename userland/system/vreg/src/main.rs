#![feature(nonpoison_rwlock, sync_nonpoison)]

mod registry;

use std::sync::Arc;
use std::num::NonZeroU32;

use vespertine_abi::app::vreg::{
    VREG_COUNT_REQUEST,
    VREG_LIST_REQUEST,
    VREG_RELOAD_REQUEST,
    VREG_RESOLVE_APP_REQUEST,
    VREG_RESOLVE_REQUEST,
};
use vespertine_abi::tag::{
    CAP_SERVICE_PUBLISH,
    CAP_VREG_CONNECT,
};
use vstd::fs::link_object;
use vstd::log::SystemLog;
use vstd::packet::types::string::decode_text;
use vstd::packet::{
    ReplyWriter,
    Request,
    ServicePacketReader,
    decode_request,
    encode_u64_value,
};
use vstd::portal::create_portal;
use vstd::prelude::*;
use vstd::proc::Waiter;
use std::sync::nonpoison::RwLock;
use vstd::vreg::{
    APPLICATION_RECORD,
    MAX_APP_NAME,
    decode_app_query,
    status_from_error,
};
use crate::registry::AppRegistry;

use std::thread;

const SESSION_STACK: usize = 64 * 1024;

type SharedRegistry = Arc<RwLock<AppRegistry>>;

fn failure(replies: &ReplyWriter<'_, Socket>, id: u32, error: Error) -> Result<(), Error> {
    let code = NonZeroU32::new(status_from_error(&error)).expect("VReg errors have a nonzero status");
    Ok(replies.failure(id, code, &error.message)?)
}

fn recv_vreg_accept(socket: &Socket) -> Result<HandleID, Error> {
    let mut bytes = [0u8; 8];
    socket.read_exact(&mut bytes)?;
    Ok(HandleID(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize))
}

fn handle_request(
    replies: &mut ReplyWriter<'_, Socket>,
    request: Request<'_>,
    registry: &SharedRegistry,
    log: &SystemLog,
) -> Result<(), Error> {
    let id = request.id;
    if !matches!(request.operation, VREG_RESOLVE_REQUEST | VREG_RESOLVE_APP_REQUEST) && !request.arguments.is_empty() {
        return failure(replies, id, Error::invalid_argument("unexpected request argument".into()));
    }

    match request.operation {
        VREG_COUNT_REQUEST => {
            let count = registry.read().count() as u64;
            Ok(replies.success(id, &encode_u64_value(count))?)
        },
        VREG_RESOLVE_REQUEST | VREG_RESOLVE_APP_REQUEST => {
            let result = if request.operation == VREG_RESOLVE_APP_REQUEST {
                decode_app_query(request.arguments).and_then(|(id, entry)| registry.read().resolve_application(id, entry))
            } else {
                decode_text(request.arguments, MAX_APP_NAME).map_err(Error::from).and_then(|name| registry.read().resolve(&name))
            }
            .and_then(|app| Ok(app.encode()?));

            match result {
                Ok(bytes) => {
                    replies.describe(APPLICATION_RECORD)?;
                    Ok(replies.success(id, &bytes)?)
                },
                Err(error) => failure(replies, id, error),
            }
        },
        VREG_LIST_REQUEST => {
            let entries = registry.read().list();
            let entries = match entries {
                Ok(entries) => entries,
                Err(error) => return failure(replies, id, error),
            };
            for app in entries {
                let bytes = match app.encode() {
                    Ok(bytes) => bytes,
                    Err(error) => return failure(replies, id, error.into()),
                };
                replies.describe(APPLICATION_RECORD)?;
                replies.item(id, &bytes)?;
            }
            Ok(replies.success(id, &[])?)
        },
        VREG_RELOAD_REQUEST => match AppRegistry::load() {
            Ok(loaded) => {
                report_skipped(&loaded, log);
                *registry.write() = loaded;
                let _ = log.write_string("vreg registry reloaded".into());
                Ok(replies.success(id, &[])?)
            },
            Err(error) => failure(replies, id, error),
        },
        _ => failure(replies, id, Error::invalid_argument("unknown VReg operation".into())),
    }
}

fn serve(socket: &Socket, registry: &SharedRegistry, log: &SystemLog) -> Result<(), Error> {
    let mut replies = ReplyWriter::new(socket);
    let mut packets = ServicePacketReader::service();
    while let Some(frame) = packets.read_packet(socket)? {
        let request = decode_request(frame.as_ref())?;
        handle_request(&mut replies, request, registry, log)?;
    }

    Ok(())
}

fn spawn_vreg_session(handle: HandleID, registry: SharedRegistry) -> Result<(), Error> {
    thread::Builder::new().stack_size(SESSION_STACK).spawn(move || {
        let log = SystemLog::connect();
        let socket = Socket::from_handle(handle);

        if let Err(error) = serve(&socket, &registry, &log) {
            let _ = log.write_string(format!("vreg session failed: {error:?}"));
        }
    })
    .map(|_| ())
    .map_err(Error::from)
}

fn publish_service() -> Result<Socket, Error> {
    let publisher = env::capability(CAP_SERVICE_PUBLISH).ok_or_else(|| Error::access_denied("service publisher was not granted".into()))?;
    let (portal, accept) = create_portal(CAP_VREG_CONNECT, AccessRights::READ | AccessRights::WRITE)?;
    link_object(publisher.id, "VRegistry", portal.handle())?;
    vstd::ready::announce()?;
    Ok(accept)
}

fn report_skipped(registry: &AppRegistry, log: &SystemLog) {
    for (app_id, error) in &registry.skipped {
        println!("[WARN] vreg skipped {app_id}: {error}");
        let _ = log.write_string(format!("vreg skipped {app_id}: {error}"));
    }
}

fn main() -> std::process::ExitCode { vstd::proc::finish(run()) }

fn run() -> Result<(), Error> {
    let log = SystemLog::connect();

    println!("[INFO] vreg starting");
    log.write_string("vreg starting".into())?;

    println!("[INFO] vreg loading registry");
    log.write_string("vreg loading registry".into())?;

    let registry = match AppRegistry::load() {
        Ok(registry) => {
            report_skipped(&registry, &log);
            Arc::new(RwLock::new(registry))
        },
        Err(error) => {
            println!("[ERROR] vreg registry load failed: {:?}", error);
            let _ = log.write_string(format!("vreg registry load failed: {:?}", error));
            return Err(error);
        },
    };

    println!("[INFO] vreg publishing service");
    log.write_string("vreg publishing service".into())?;

    let accept = match publish_service() {
        Ok(accept) => accept,
        Err(error) => {
            println!("[ERROR] vreg service publish failed: {:?}", error);
            let _ = log.write_string(format!("vreg service publish failed: {:?}", error));
            return Err(error);
        },
    };

    println!("[INFO] vreg online");
    log.write_string("vreg online".into())?;

    let mut waiter = Waiter::new().readable(accept.handle());

    loop {
        waiter.wait()?;

        if waiter.ready(0) {
            match recv_vreg_accept(&accept) {
                Ok(session) => {
                    if let Err(error) = spawn_vreg_session(session, registry.clone()) {
                        let _ = log.write_string(format!("failed to spawn vreg session: {:?}", error));
                    }
                },
                Err(error) => {
                    let _ = log.write_string(format!("invalid vreg accept message: {:?}", error));
                },
            }
        }

        waiter.clear();
    }
}
