use std::sync::Arc;

use vasync::race;
use vstd::net::protocol::{
    ConnectionState,
    Failure,
    READABLE,
    region,
};
use vstd::net::ring::{
    self,
    Producer,
};

use super::{
    CHUNK,
    Receiving,
    Transfer,
    failure,
};
use crate::lwip::tcp::TcpConnection;

impl Transfer {
    pub(super) async fn receive(&self, tcp: &TcpConnection) -> Result<(), Failure> {
        let mut ring = Producer::new(Arc::clone(&self.region), ring::RECEIVE);
        let mut buf = vec![0; CHUNK];
        let mut window = tcp.window(region::RECEIVE_LEN).map_err(failure)?;
        loop {
            self.configure(tcp);
            let unread = if self.control.receiving.get() == Receiving::Discarding {
                0
            } else {
                ring.unread().map_err(|_| Failure::InvalidRequest)?
            };
            window.consumed(unread).map_err(|_| Failure::InvalidRequest)?;
            let data = async { window.read(&mut buf).await.map(Some).map_err(failure) };
            let changed = async {
                self.control.receive_changed.wait().await;
                Ok(None)
            };
            let Some(count) = race(data, changed).await? else { continue };
            if count == 0 {
                self.control.receiving.set(Receiving::Finished);
                return self.set_state(ConnectionState::Finished);
            }
            if self.control.receiving.get() == Receiving::Discarding {
                continue;
            }
            if ring.write(&buf[..count]).map_err(|_| Failure::InvalidRequest)? != count {
                return Err(Failure::InvalidRequest);
            }
            self.raise(READABLE)?;
        }
    }
}
