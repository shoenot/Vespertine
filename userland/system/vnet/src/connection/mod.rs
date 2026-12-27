mod receive;
mod send;

use std::rc::Rc;
use std::sync::{
    Arc,
    Weak,
};
use std::cell::Cell;
use std::sync::atomic::{
    AtomicU32,
    Ordering,
};

use vasync::{
    race,
    try_join,
};
use vespertine_abi::Signal;
use vstd::event::Event;
use vstd::log::SystemLog;
use vstd::net::protocol::{
    ConnectionState,
    Failure,
    Open,
    READABLE,
    WRITABLE,
    address_bytes,
    region,
};
use vstd::vmo::SharedVmo;

use crate::limits::{
    Permit,
    Record,
};
use crate::lwip::tcp::TcpConnection;
use crate::lwip::{
    TransportError,
    dns,
};
use crate::notify::Notify;
use crate::stack::Stack;
use crate::lwip::tcp::Options;
use crate::lwip::raw;

const CHUNK: usize = 16 * 1024;
const LINGER_NS: u64 = 30_000_000_000;

const _: () = assert!(raw::TCP_TTL == region::DEFAULT_TTL as u32);

pub fn failure(error: TransportError) -> Failure {
    match error {
        TransportError::Refused => Failure::Refused,
        TransportError::Reset => Failure::Reset,
        TransportError::TimedOut => Failure::TimedOut,
        TransportError::Unreachable => Failure::Unreachable,
        TransportError::Exhausted => Failure::ResourceExhausted,
        TransportError::InvalidHost => Failure::InvalidRequest,
        TransportError::HostNotFound => Failure::HostNotFound,
        TransportError::Internal => Failure::Internal,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Resolving,
    Connecting,
    Established,
    Terminated,
}
#[derive(Clone, Copy)]
enum Sending {
    Accepting,
    Draining(u32),
    Finished,
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum Receiving {
    Forwarding,
    Discarding,
    Finished,
}
enum Outcome {
    Complete,
    Cancelled,
    DrainTimeout,
    Failed(Failure),
}

/// only the running task keeps the mapping, event and global permit alive
pub struct Connection {
    _record: Record,
    mapping: Weak<SharedVmo>,
    phase: Cell<Phase>,
    sending: Cell<Sending>,
    receiving: Cell<Receiving>,
    send_changed: Notify,
    receive_changed: Notify,
    closed: Notify,
}

struct Transfer {
    control: Rc<Connection>,
    region: Arc<SharedVmo>,
    event: Event,
    _active: Permit,
}

impl Connection {
    pub fn start(
        stack: Stack,
        open: Open,
        region: Arc<SharedVmo>,
        event: Event,
        record: Record,
        active: Permit,
        log: Rc<SystemLog>,
    ) -> Rc<Self> {
        let control = Rc::new(Self {
            _record: record,
            mapping: Arc::downgrade(&region),
            phase: Cell::new(Phase::Resolving),
            sending: Cell::new(Sending::Accepting),
            receiving: Cell::new(Receiving::Forwarding),
            send_changed: Notify::default(),
            receive_changed: Notify::default(),
            closed: Notify::default(),
        });
        let task = Transfer { control: Rc::clone(&control), region, event, _active: active };
        stack.handle.clone().spawn(async move {
            let outcome = task.run(&open, &stack).await;
            task.control.phase.set(Phase::Terminated);
            match outcome {
                Outcome::Failed(error) => {
                    let _ = task.set_state(ConnectionState::Failed(error));
                },
                Outcome::DrainTimeout => {
                    let _ = log.warn(&format!("TCP drain expired after {} seconds", LINGER_NS / 1_000_000_000));
                },
                Outcome::Complete | Outcome::Cancelled => {},
            }
        });
        control
    }

    pub fn wake(&self) {
        if self.phase.get() == Phase::Established {
            if matches!(self.sending.get(), Sending::Accepting) {
                self.send_changed.notify();
            }
            if self.receiving.get() == Receiving::Forwarding {
                self.receive_changed.notify();
            }
        }
    }

    pub fn close(&self) {
        let Some(region) = self.mapping.upgrade() else { return };
        // freeze the boundary even if the client retains a writable mapping
        if matches!(self.sending.get(), Sending::Accepting) {
            self.sending.set(Sending::Draining(region.atomic::<AtomicU32>(region::SEND_TAIL).load(Ordering::Acquire)));
        }
        if self.receiving.get() == Receiving::Forwarding {
            self.receiving.set(Receiving::Discarding);
        }
        self.closed.notify();
        self.send_changed.notify();
        self.receive_changed.notify();
    }
}

impl Transfer {
    async fn run(&self, open: &Open, stack: &Stack) -> Outcome {
        let shutdown = async {
            self.control.closed.wait().await;
            if matches!(self.control.phase.get(), Phase::Resolving | Phase::Connecting) {
                match self.control.sending.get() {
                    Sending::Draining(0) => return Outcome::Cancelled,
                    Sending::Draining(n) if n as usize > region::SEND_LEN => return Outcome::Failed(Failure::InvalidRequest),
                    _ => {},
                }
            }
            match stack.handle.sleep(LINGER_NS).await {
                Ok(()) => Outcome::DrainTimeout,
                Err(_) => Outcome::Failed(Failure::Internal),
            }
        };
        race(shutdown, async {
            match self.transfer(open, stack).await {
                Ok(()) => Outcome::Complete,
                Err(error) => Outcome::Failed(error),
            }
        })
        .await
    }

    async fn transfer(&self, open: &Open, stack: &Stack) -> Result<(), Failure> {
        let address = dns::resolve_ipv4(&open.host, stack).map_err(failure)?.await.map_err(failure)?;
        self.control.phase.set(Phase::Connecting);
        let tcp = TcpConnection::connect(address, open.port, stack).await.map_err(failure)?;
        self.control.phase.set(Phase::Established);
        self.publish_addresses(&tcp)?;
        self.set_state(ConnectionState::Open)?;
        // drain already received pbufs before publishing a concurrent reset
        race(try_join(self.receive(&tcp), self.send(&tcp)), async { Err(failure(tcp.failure().await)) }).await
    }

    fn set_state(&self, state: ConnectionState) -> Result<(), Failure> {
        self.region.atomic::<AtomicU32>(region::STATE).store(state.to_word(), Ordering::Release);
        self.raise(READABLE | WRITABLE)
    }

    fn publish_addresses(&self, tcp: &TcpConnection) -> Result<(), Failure> {
        let (local, remote) = tcp.addresses().map_err(failure)?;
        for (address, at, port) in
            [(local, region::LOCAL_ADDRESS, region::LOCAL_PORT), (remote, region::REMOTE_ADDRESS, region::REMOTE_PORT)]
        {
            self.region.copy_in(at, &address_bytes(address.ip()));
            self.region.atomic::<AtomicU32>(port).store(address.port().into(), Ordering::Relaxed);
        }
        Ok(())
    }

    fn configure(&self, tcp: &TcpConnection) {
        let options = self.region.atomic::<AtomicU32>(region::OPTIONS).load(Ordering::Acquire);
        let ttl = match self.region.atomic::<AtomicU32>(region::TTL).load(Ordering::Acquire) as u8 {
            0 => region::DEFAULT_TTL,
            ttl => ttl,
        };
        tcp.configure(Options { no_delay: options & region::NO_DELAY != 0, keep_alive: options & region::KEEP_ALIVE != 0, ttl });
    }

    fn raise(&self, signals: Signal) -> Result<(), Failure> { self.event.update(signals, Signal::new()).map_err(|_| Failure::Internal) }
}
