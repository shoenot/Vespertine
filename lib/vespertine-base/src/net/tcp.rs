use alloc::sync::Arc;
use core::net::SocketAddr;
use core::sync::atomic::{
    AtomicBool, AtomicU32, Ordering,
};

use vespertine_abi::{
    HandleID,
    Signal,
};
use vpacket::io::{
    Read,
    Write,
};
use vsys::{
    NO_DEADLINE,
    SysError,
};

use super::Session;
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
use crate::net::protocol::address_from_bytes;
use crate::vmo::SharedVmo;
use crate::{
    Error,
    Mutex,
};

/// clones share one connection, which closes with the last of them
#[derive(Clone)]
pub struct TcpStream(Arc<Connection>);

struct Connection {
    lease: Lease,
    event: Event,
    region: Arc<SharedVmo>,
    read_closed: AtomicBool,

    rx: Mutex<Consumer>,
    tx: Mutex<Producer>,
}

impl Connection {
    fn state(&self) -> ConnectionState {
        let word = self.region.atomic::<AtomicU32>(region::STATE).load(Ordering::Acquire);
        ConnectionState::from_word(word)
    }

    fn is_finished(&self) -> bool { self.region.atomic::<AtomicU32>(region::SEND_FINISHED).load(Ordering::Acquire) != 0 }

    /// clears signal only when there's nothing to do 
    fn attempt(&self, signal: Signal, mut op: impl FnMut() -> Result<Option<usize>, Error>) -> Result<usize, Error> {
        if let Some(n) = op()? {
            return Ok(n);
        };
        self.event.update(Signal::new(), signal)?;
        // checked before the last look, so nothing the service did before it went away is missed
        let alive = self.lease.session.is_alive();
        match op() {
            Ok(None) if alive => Err(SysError::WouldBlock.into()),
            Ok(None) => {
                let _ = self.event.update(signal, Signal::new());
                Err(Error::Disconnected)
            },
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

    fn blocking(&self, signal: Signal, deadline_ns: u64, mut op: impl FnMut() -> Result<usize, Error>) -> Result<usize, Error> {
        loop {
            match op() {
                Err(error) if error.is_would_block() => self.lease.session.wait(&self.event, signal, deadline_ns)?,
                result => return result,
            }
        }
    }

    /// 0 when empty
    fn receive(&self, mut take: impl FnMut(&mut Consumer) -> Result<usize, Error>) -> Result<usize, Error> {
        let mut rx = self.rx.lock();

        self.attempt(READABLE, || {
            let state = self.state();
            let count = take(&mut rx)?;
            if count != 0 {
                return Ok(Some(count));
            }
            match state {
                ConnectionState::Failed(error) => Err(error.into()),
                ConnectionState::Finished => Ok(Some(0)),
                _ if self.read_closed.load(Ordering::Acquire) => Ok(Some(0)),
                _ => Ok(None),
            }
        })
    }

    fn address(&self, address: usize, port: usize) -> SocketAddr {
        let mut bytes = [0; 16];
        self.region.copy_out(address, &mut bytes);
        let port = self.region.atomic::<AtomicU32>(port).load(Ordering::Relaxed);
        SocketAddr::new(address_from_bytes(bytes), port as u16)
    }

    fn options(&self) -> &AtomicU32 { self.region.atomic(region::OPTIONS) }

    fn set_option(&self, option: u32, enabled: bool) -> Result<(), Error> {
        if enabled {
            self.options().fetch_or(option, Ordering::Release);
        } else {
            self.options().fetch_and(!option, Ordering::Release);
        }
        self.lease.session.ring()
    }
}

impl TcpStream {
    /// asks for a connection without waiting for it
    pub fn start(session: &Arc<Session>, host: &str, port: u16) -> Result<Self, Error> {
        let (lease, event, region) = session.open(host, port)?;
        Ok(Self(Arc::new(Connection {
            lease,
            event,
            read_closed: AtomicBool::new(false),
            rx: Mutex::new(Consumer::new(Arc::clone(&region), ring::RECEIVE)),
            tx: Mutex::new(Producer::new(Arc::clone(&region), ring::SEND)),
            region,
        })))
    }

    /// `WouldBlock` while connecting. `WRITABLE` is raised once that changes
    pub fn try_open(&self) -> Result<(), Error> {
        let c = &self.0;
        c.attempt(WRITABLE, || match c.state() {
            ConnectionState::Connecting => Ok(None),
            ConnectionState::Failed(error) => Err(error.into()),
            ConnectionState::Open | ConnectionState::Finished => Ok(Some(0)),
        })?;
        Ok(())
    }

    pub fn open(session: &Arc<Session>, host: &str, port: u16, deadline_ns: u64) -> Result<Self, Error> {
        let stream = Self::start(session, host, port)?;
        stream.0.blocking(WRITABLE, deadline_ns, || stream.try_open().map(|()| 0))?;
        Ok(stream)
    }

    /// raises `READABLE` and `WRITABLE`
    pub fn event(&self) -> &Event { &self.0.event }

    pub fn session_failure_sources(&self) -> [(HandleID, Signal); 2] { self.0.lease.session.failure_sources() }

    pub fn try_read(&self, buf: &mut [u8]) -> Result<usize, Error> {
        if buf.is_empty() {
            return Ok(0);
        };
        let count = self.0.receive(|rx| rx.read(buf))?;
        if count != 0 {
            let _ = self.0.lease.session.ring();
        }
        Ok(count)
    }

    pub fn try_peek(&self, buf: &mut [u8]) -> Result<usize, Error> {
        if buf.is_empty() {
            return Ok(0);
        };
        self.0.receive(|rx| rx.peek(buf))
    }

    pub fn try_write(&self, buf: &[u8]) -> Result<usize, Error> {
        if buf.is_empty() {
            return Ok(0);
        };
        let c = &self.0;
        let mut tx = c.tx.lock();
        c.attempt(WRITABLE, || {
            if let ConnectionState::Failed(error) = c.state() {
                return Err(error.into());
            };
            if c.is_finished() {
                return Err(SysError::BrokenPipe.into());
            }

            let count = tx.write(buf)?;
            if count == 0 {
                return Ok(None);
            };
            let _ = c.lease.session.ring();
            Ok(Some(count))
        })
    }

    pub fn read_until(&self, buf: &mut [u8], deadline_ns: u64) -> Result<usize, Error> {
        self.0.blocking(READABLE, deadline_ns, || self.try_read(buf))
    }

    pub fn peek_until(&self, buf: &mut [u8], deadline_ns: u64) -> Result<usize, Error> {
        self.0.blocking(READABLE, deadline_ns, || self.try_peek(buf))
    }

    pub fn write_until(&self, buf: &[u8], deadline_ns: u64) -> Result<usize, Error> {
        self.0.blocking(WRITABLE, deadline_ns, || self.try_write(buf))
    }

    /// ends the sending side. what has been written still gets sent
    pub fn finish(&self) -> Result<(), Error> {
        let c = &self.0;
        let _tx = c.tx.lock();
        if c.is_finished() {
            return Ok(());
        }

        if let ConnectionState::Failed(error) = c.state() {
            return Err(error.into());
        }

        c.region.atomic::<AtomicU32>(region::SEND_FINISHED).store(1, Ordering::Release);
        let notified = c.lease.session.ring();
        c.event.update(WRITABLE, Signal::new())?;
        notified
    }

    pub fn local_addr(&self) -> SocketAddr { self.0.address(region::LOCAL_ADDRESS, region::LOCAL_PORT) }

    pub fn peer_addr(&self) -> SocketAddr { self.0.address(region::REMOTE_ADDRESS, region::REMOTE_PORT) }

    /// why the connection broke, if it did
    pub fn failure(&self) -> Option<Error> {
        let alive = self.0.lease.session.is_alive();
        match self.0.state() {
            ConnectionState::Failed(failure) => Some(failure.into()),
            ConnectionState::Finished if self.0.is_finished() => None,
            _ if alive => None,
            _ => Some(Error::Disconnected),
        }
    }

    pub fn no_delay(&self) -> bool { self.0.options().load(Ordering::Relaxed) & region::NO_DELAY != 0 }

    /// send small writes right away instead of gathering them
    pub fn set_no_delay(&self, enabled: bool) -> Result<(), Error> { self.0.set_option(region::NO_DELAY, enabled) }

    pub fn keep_alive(&self) -> bool { self.0.options().load(Ordering::Relaxed) & region::KEEP_ALIVE != 0 }

    /// probe the peer when the connection has been idle for long
    pub fn set_keep_alive(&self, enabled: bool) -> Result<(), Error> { self.0.set_option(region::KEEP_ALIVE, enabled) }

    pub fn ttl(&self) -> u8 {
        match self.0.region.atomic::<AtomicU32>(region::TTL).load(Ordering::Relaxed) {
            0 => region::DEFAULT_TTL,
            ttl => ttl as u8,
        }
    }

    /// 0 for the default
    pub fn set_ttl(&self, ttl: u8) -> Result<(), Error> {
        self.0.region.atomic::<AtomicU32>(region::TTL).store(u32::from(ttl), Ordering::Release);
        self.0.lease.session.ring()
    }

    /// ends the reading side. what has already arrived can still be read
    pub fn close_read(&self) -> Result<(), Error> {
        self.0.read_closed.store(true, Ordering::Release);
        self.0.event.update(READABLE, Signal::new())
    }
}

impl Read for TcpStream {
    type Error = Error;

    fn read(&self, buf: &mut [u8]) -> Result<usize, Error> { self.read_until(buf, NO_DEADLINE) }
}

impl Write for TcpStream {
    type Error = Error;

    fn write(&self, buf: &[u8]) -> Result<usize, Error> { self.write_until(buf, NO_DEADLINE) }
}
