use std::rc::Rc;

use vasync::socket::AsyncSocket;
use vasync::{
    AsyncRead,
    Handle,
};
use vespertine_abi::HandleID;
use vstd::log::SystemLog;
use vstd::net::protocol::NETWORK_SERVICE;
use vstd::socket::Socket;
use vstd::{
    Error, StdResult, provider,
};
use vsys::sys_close;

use crate::limits::Limits;
use crate::session::Session;
use crate::stack::Stack;
/// a session handle and the client's process handle, both u32
const ACCEPT_LEN: usize = 8;

pub fn publish(handle: &Handle) -> StdResult<AsyncSocket> {
    let accept = provider::serve(NETWORK_SERVICE.capability, NETWORK_SERVICE.rights)?;
    Ok(AsyncSocket::new(accept, handle))
}

pub async fn serve(handle: Handle, accept: AsyncSocket, stack: Stack, log: Rc<SystemLog>) -> StdResult<()> {
    let limits = Limits::new();
    let mut message = [0; ACCEPT_LEN];
    loop {
        match accept.read(&mut message).await {
            Ok(ACCEPT_LEN) => {},
            Ok(_) => return Err(Error::io("network accept stream closed or truncated".into())),
            Err(error) => {
                return Err(error);
            },
        }
        let [s0, s1, s2, s3, p0, p1, p2, p3] = message;
        let _ = sys_close(HandleID(u32::from_le_bytes([p0, p1, p2, p3]) as usize));
        let socket = Socket::from_handle(HandleID(u32::from_le_bytes([s0, s1, s2, s3]) as usize));

        let Some(budget) = limits.session() else {
            let _ = log.warn("refused a network client: too many sessions");
            continue;
        };
        let session = Session::new(&handle, socket, stack.clone(), budget, Rc::clone(&log));
        let log = Rc::clone(&log);
        handle.spawn(async move {
            if let Err(error) = session.run().await {
                let _ = log.warn(&format!("network session ended: {error}"));
            }
        });
    }
}
