use std::future::Future;
use std::num::NonZeroU32;
use std::rc::Rc;

use vasync::socket::AsyncSocket;
use vasync::{
    AsyncRead,
    Handle,
};
use vespertine_abi::HandleID;
use vespertine_abi::packet::KIND_REPLY;
use vstd::log::SystemLog;
use vstd::packet::{
    PacketRef,
    Reply,
    ReplyBody,
    encode_reply,
};
use vstd::socket::Socket;
use vstd::{
    Error,
    StdResult,
};
use vsys::sys_close;

pub struct Failure {
    pub code: NonZeroU32,
    pub message: String,
}

impl Failure {
    pub fn new(code: NonZeroU32, error: Error) -> Self { Self { code, message: error.to_string() } }
}

pub fn serve<F: Future<Output = StdResult<()>> + 'static>(
    handle: &Handle,
    accept: Socket,
    name: &'static str,
    log: Rc<SystemLog>,
    session: impl Fn(AsyncSocket) -> F + 'static,
) {
    let accept = AsyncSocket::new(accept, handle);
    let sessions = handle.clone();
    handle.spawn(async move {
        if let Err(error) = accept_clients(&sessions, accept, name, &log, session).await {
            let _ = log.error(&format!("{name} stopped: {error:?}"));
        }
    });
}

async fn accept_clients<F: Future<Output = StdResult<()>> + 'static>(
    handle: &Handle,
    accept: AsyncSocket,
    name: &'static str,
    log: &Rc<SystemLog>,
    session: impl Fn(AsyncSocket) -> F,
) -> StdResult<()> {
    let mut message = [0; 8];
    while accept.read_exact_or_eof(&mut message).await? {
        let [s0, s1, s2, s3, p0, p1, p2, p3] = message;
        let _ = sys_close(HandleID(u32::from_le_bytes([p0, p1, p2, p3]) as usize));
        let socket = Socket::from_handle(HandleID(u32::from_le_bytes([s0, s1, s2, s3]) as usize));

        let session = session(AsyncSocket::new(socket, handle));
        let log = log.clone();
        handle.spawn(async move {
            if let Err(error) = session.await {
                let _ = log.warn(&format!("{name} session ended: {error:?}"));
            }
        });
    }
    Ok(())
}

pub async fn reply(socket: &AsyncSocket, id: u32, result: &Result<Vec<u8>, Failure>) -> StdResult<()> {
    let body = match result {
        Ok(value) => ReplyBody::Success(value),
        Err(failure) => ReplyBody::Failure { code: failure.code, message: &failure.message },
    };
    socket.write_packet(PacketRef::new(KIND_REPLY, &encode_reply(Reply { id, body })?)).await
}
