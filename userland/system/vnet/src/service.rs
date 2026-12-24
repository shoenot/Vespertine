use alloc::format;
use alloc::rc::Rc;

use vasync::Handle;
use vasync::socket::AsyncSocket;
use vasync::{AsyncRead, AsyncWrite};
use vespertine_abi::HandleID;
use vespertine_abi::tag::CAP_SERVICE_PUBLISH;
use vstd::fs::link_object;
use vstd::log::SystemLog;
use vstd::net::protocol::NETWORK_SERVICE;
use vstd::portal::create_portal;
use vstd::socket::Socket;
use vstd::{
    Error,
    StdResult,
    env,
};
use vsys::sys_close;

use crate::limits::Limits;
use crate::session::Session;
use crate::stack::Stack;
/// a session handle and the client's process handle, both u32
const ACCEPT_LEN: usize = 8;

pub fn publish(handle: &Handle) -> StdResult<AsyncSocket> {
    let publisher =
        env::capability(CAP_SERVICE_PUBLISH).ok_or_else(|| Error::access_denied("launched without a service publisher".into()))?;
    let (portal, accept) = create_portal(NETWORK_SERVICE.capability, NETWORK_SERVICE.rights)?;
    link_object(publisher.id, "Network", portal.handle())?;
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
