extern crate alloc;
use vstd::portal::create_portal;
use vstd::prelude::*;

mod accounts;

use core::num::NonZeroU32;

use vespertine_abi::UserID;
use vespertine_abi::app::auth::*;
use vespertine_abi::tag::{
    CAP_AUTH_CONNECT,
    CAP_SERVICE_PUBLISH,
};
use vstd::auth::{
    ACCOUNT_RECORD,
    AccountInfo,
    MAX_USER_NAME,
    status_from_error,
};
use vstd::fs::link_object;
use vstd::log::SystemLog;
use vstd::packet::types::string::decode_text;
use vstd::packet::{
    ReplyWriter,
    Request,
    ServicePacketReader,
    decode_request,
    decode_u64_value,
};
use vstd::proc::Waiter;
use crate::accounts::AccountStore;
use std::thread;

const SESSION_STACK: usize = 64 * 1024;

fn recv_auth_accept(socket: &Socket) -> Result<HandleID, Error> {
    let mut bytes = [0u8; 8];
    socket.read_exact(&mut bytes)?;
    Ok(HandleID(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize))
}

fn lookup(request: Request<'_>, accounts: &AccountStore) -> Result<AccountInfo, Error> {
    let account = match request.operation {
        AUTH_DEFAULT_USER_REQUEST if request.arguments.is_empty() => accounts.default_user()?,
        AUTH_LOOKUP_ID_REQUEST => {
            let id = u16::try_from(decode_u64_value(request.arguments)?)
                .map_err(|_| Error::invalid_argument("account ID exceeds u16".into()))?;
            accounts.by_id(UserID(id))?
        },
        AUTH_LOOKUP_NAME_REQUEST => {
            let name = decode_text(request.arguments, MAX_USER_NAME)?;
            accounts.by_name(&name)?
        },
        _ => return Err(Error::invalid_argument("unknown or invalid Auth request".into())),
    };

    account.info()
}

fn serve(socket: &Socket, accounts: &AccountStore) -> Result<(), Error> {
    let mut replies = ReplyWriter::new(socket);

    let mut packets = ServicePacketReader::service();
    while let Some(frame) = packets.read_packet(socket)? {
        let request = decode_request(frame.as_ref())?;
        let id = request.id;
        match lookup(request, accounts).and_then(|account| account.encode()) {
            Ok(value) => {
                replies.describe(ACCOUNT_RECORD)?;
                replies.success(id, &value)?;
            },
            Err(error) => {
                let code = NonZeroU32::new(status_from_error(&error)).expect("Auth errors have a nonzero status");
                replies.failure(id, code, &error.message)?;
            },
        }
    }
    Ok(())
}

fn spawn_auth_session(handle: HandleID, accounts: Arc<AccountStore>) -> Result<(), Error> {
    thread::Builder::new().stack_size(SESSION_STACK).spawn(move || {
        let log = SystemLog::connect();
        let socket = Socket::from_handle(handle);

        if let Err(error) = serve(&socket, &accounts) {
            let _ = log.write_string(format!("auth session failed: {error:?}"));
        }
    })
    .map(|_| ())
    .map_err(Error::from)
}
fn publish_service() -> Result<Socket, Error> {
    let publisher = env::capability(CAP_SERVICE_PUBLISH).ok_or_else(|| Error::access_denied("service publisher was not granted".into()))?;
    let (portal, accept) = create_portal(CAP_AUTH_CONNECT, AccessRights::READ | AccessRights::WRITE)?;
    link_object(publisher.id, "Auth", portal.handle())?;
    vstd::ready::announce()?;
    Ok(accept)
}

fn main() -> std::process::ExitCode { vstd::proc::finish(run()) }

fn run() -> Result<(), Error> {
    let log = SystemLog::connect();

    println!("[INFO] auth starting");
    log.write_string("auth starting".into())?;

    println!("[INFO] auth loading accounts");
    log.write_string("auth loading accounts".into())?;

    let accounts = match AccountStore::load() {
        Ok(accounts) => Arc::new(accounts),
        Err(error) => {
            println!("[ERROR] auth account load failed: {:?}", error);
            let _ = log.write_string(format!("auth account load failed: {:?}", error));
            return Err(error);
        },
    };

    println!("[INFO] auth publishing service");
    log.write_string("auth publishing service".into())?;

    let accept = match publish_service() {
        Ok(accept) => accept,
        Err(error) => {
            println!("[ERROR] auth service publish failed: {:?}", error);
            let _ = log.write_string(format!("auth service publish failed: {:?}", error));
            return Err(error);
        },
    };

    println!("[INFO] auth online");
    log.write_string("auth online".into())?;

    let mut waiter = Waiter::new().readable(accept.handle());

    loop {
        waiter.wait()?;

        if waiter.ready(0) {
            match recv_auth_accept(&accept) {
                Ok(session) => {
                    if let Err(error) = spawn_auth_session(session, accounts.clone()) {
                        let _ = log.write_string(format!("failed to spawn auth session: {:?}", error));
                    }
                },
                Err(error) => {
                    let _ = log.write_string(format!("invalid auth accept message: {:?}", error));
                },
            }
        }
        waiter.clear();
    }
}
