use std::sync::Arc;
use std::sync::atomic::{
    AtomicU32,
    Ordering,
};

use vstd::net::protocol::{
    Failure,
    WRITABLE,
    region,
};
use vstd::net::ring::{
    self,
    Consumer,
};

use super::{
    CHUNK,
    Sending,
    Transfer,
    failure,
};
use crate::lwip::tcp::TcpConnection;

impl Transfer {
    pub(super) async fn send(&self, tcp: &TcpConnection) -> Result<(), Failure> {
        let mut ring = Consumer::new(Arc::clone(&self.region), ring::SEND);
        let mut buf = vec![0; CHUNK];
        let mut head = 0u32;
        loop {
            self.configure(tcp);
            // FIN is published after the final tail
            if matches!(self.control.sending.get(), Sending::Accepting) &&
                self.region.atomic::<AtomicU32>(region::SEND_FINISHED).load(Ordering::Acquire) != 0
            {
                let tail = self.region.atomic::<AtomicU32>(region::SEND_TAIL).load(Ordering::Acquire);
                self.control.sending.set(Sending::Draining(tail));
            }
            let limit = match self.control.sending.get() {
                Sending::Accepting => CHUNK,
                Sending::Draining(tail) => {
                    let left = tail.wrapping_sub(head) as usize;
                    if left > region::SEND_LEN {
                        return Err(Failure::InvalidRequest);
                    }
                    if left == 0 {
                        tcp.finish().map_err(failure)?;
                        self.control.sending.set(Sending::Finished);
                        return Ok(());
                    }
                    left.min(CHUNK)
                },
                Sending::Finished => return Ok(()),
            };
            let count = ring.read(&mut buf[..limit]).map_err(|_| Failure::InvalidRequest)?;
            if count == 0 {
                if matches!(self.control.sending.get(), Sending::Draining(_)) {
                    return Err(Failure::InvalidRequest);
                }
                self.control.send_changed.wait().await;
                continue;
            }
            head = head.wrapping_add(count as u32);
            self.raise(WRITABLE)?;
            tcp.write_all(&buf[..count]).await.map_err(failure)?;
        }
    }
}
