use std::sync::Arc;
use std::sync::atomic::{
    AtomicU32,
    Ordering,
};

use vespertine_abi::Signal;

use super::protocol::{
    ConnectionState,
    READABLE,
    WRITABLE,
    region,
};
use super::ring::{
    self,
    Consumer,
    Producer,
};
use super::session::Lease;
use crate::event::Event;
use std::sync::nonpoison::Mutex;
use crate::vmo::SharedVmo;
use crate::{
    Error,
    ErrorKind,
    Read,
    StdResult,
    Write,
};

#[derive(Clone)]
pub struct TcpStream(Arc<Connection>);

struct Connection {
    lease: Lease,
    event: Event,
    region: Arc<SharedVmo>,

    rx: Mutex<Consumer>,
    tx: Mutex<Producer>,
}

impl Connection {
    fn state(&self) -> ConnectionState {
        let word = self.region.atomic::<AtomicU32>(region::STATE).load(Ordering::Acquire);
        ConnectionState::from_word(word)
    }

    fn attempt(&self, signal: Signal, mut op: impl FnMut() -> StdResult<Option<usize>>) -> StdResult<usize> {
        if let Some(n) = op()? {
            return Ok(n);
        };
        self.event.update(Signal::new(), signal)?;
        match op() {
            Ok(None) => Err(Error::would_block("TCP operation would block".into())),
            Ok(Some(n)) => {
                let _ = self.event.update(signal, Signal::new());
                Ok(n)
            },
            Err(error) => {
                let _ = self.event.update(signal, Signal::new());
                Err(error)
            },
        }
    }

    fn blocking(&self, signal: Signal, mut op: impl FnMut() -> StdResult<usize>) -> StdResult<usize> {
        loop {
            match op() {
                Err(e) if e.kind == ErrorKind::WouldBlock => {
                    self.lease.session.wait(&self.event, signal)?;
                },
                result => return result,
            }
        }
    }
}

impl TcpStream {
    pub(super) fn establish(lease: Lease, event: Event, region: Arc<SharedVmo>) -> StdResult<Self> {
        let connection = Connection {
            lease,
            event,
            rx: Mutex::new(Consumer::new(Arc::clone(&region), ring::RECEIVE)),
            tx: Mutex::new(Producer::new(Arc::clone(&region), ring::SEND)),
            region,
        };

        loop {
            connection.event.update(Signal::new(), WRITABLE)?;
            match connection.state() {
                ConnectionState::Connecting => connection.lease.session.wait(&connection.event, WRITABLE)?,
                ConnectionState::Failed(error) => return Err(error.into()),
                ConnectionState::Open | ConnectionState::Finished => return Ok(Self(Arc::new(connection))),
            }
        }
    }

    pub fn event(&self) -> &Event { &self.0.event }

    pub fn try_read(&self, buf: &mut [u8]) -> StdResult<usize> {
        if buf.is_empty() {
            return Ok(0);
        };

        let c = &self.0;
        let mut rx = c.rx.lock();

        c.attempt(READABLE, || {
            let state = c.state();
            let count = rx.read(buf)?;
            if count != 0 {
                let _ = c.lease.session.ring();
                return Ok(Some(count));
            }
            match state {
                ConnectionState::Failed(error) => Err(error.into()),
                ConnectionState::Finished => Ok(Some(0)),
                _ => Ok(None),
            }
        })
    }

    pub fn try_write(&self, buf: &[u8]) -> StdResult<usize> {
        if buf.is_empty() {
            return Ok(0);
        };
        let c = &self.0;
        let mut tx = c.tx.lock();
        c.attempt(WRITABLE, || {
            if let ConnectionState::Failed(error) = c.state() {
                return Err(error.into());
            };
            let finished = c.region.atomic::<AtomicU32>(region::SEND_FINISHED).load(Ordering::Acquire);

            if finished != 0 {
                return Err(Error::broken_socket("TCP sending has finished".into()));
            }

            let count = tx.write(buf)?;
            if count == 0 {
                return Ok(None);
            };
            let _ = c.lease.session.ring();
            Ok(Some(count))
        })
    }

    pub fn finish(&self) -> StdResult<()> {
        let c = &self.0;
        let _tx = c.tx.lock();
        let finished = c.region.atomic::<AtomicU32>(region::SEND_FINISHED);
        if finished.load(Ordering::Acquire) != 0 {
            return Ok(());
        }

        if let ConnectionState::Failed(error) = c.state() {
            return Err(error.into());
        }

        finished.store(1, Ordering::Release);
        let notified = c.lease.session.ring();
        c.event.update(WRITABLE, Signal::new())?;
        notified
    }

    pub fn session_failure_sources(&self) -> [(vespertine_abi::HandleID, Signal); 2] { self.0.lease.session.failure_sources() }
}

impl Read for TcpStream {
    type Error = Error;

    fn read(&self, buf: &mut [u8]) -> StdResult<usize> { self.0.blocking(READABLE, || self.try_read(buf)) }
}

impl Write for TcpStream {
    type Error = Error;

    fn write(&self, buf: &[u8]) -> StdResult<usize> { self.0.blocking(WRITABLE, || self.try_write(buf)) }
}
