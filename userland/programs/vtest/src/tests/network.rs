use std::time::Duration;
use std::thread;
use std::sync::Arc;
use std::sync::atomic::{
    AtomicU32,
    Ordering,
};

use vespertine_abi::Signal;
use vstd::event::Event;
use vstd::net::protocol::{
    BELL,
    BELL_RIGHTS,
    ConnectionState,
    EVENT_RIGHTS,
    Failure,
    Hello,
    NETWORK_SERVICE,
    OP_CLOSE,
    OP_HELLO,
    OP_OPEN,
    Open,
    Opened,
    POOL_RIGHTS,
    READABLE,
    REGION_RIGHTS,
    VERSION,
    WRITABLE,
    region,
};
use vstd::net::ring::{
    Consumer,
    Producer,
    RECEIVE,
    SEND,
};
use vstd::packet::{
    ServiceClient,
    encode_u64_value,
};
use vstd::portal::{
    accept_handle,
    offer_handle,
};
use vstd::proc::wait_until;
use vstd::socket::Socket;
use vstd::time::{
    get_monotonic_time,
};
use vstd::vmo::{
    MemoryPool,
    SharedVmo,
    Vmo,
};
use vstd::{
    Error,
    env,
};
use std::io::{self, Read as _, Write as _};
use std::net::{Shutdown, SocketAddr, TcpStream as StdTcpStream, ToSocketAddrs};

/// the host, through QEMU's user networking
const HOST: &str = "10.0.2.2";
const CLOSED_PORT: u16 = 1;
const ECHO_PORT: u16 = 9500;
const ECHO_LEN: usize = 1024 * 1024;
const STALLED: usize = 8;
/// more than a connection holds, so the window has to close
const STALL_LEN: usize = region::RECEIVE_LEN + 64 * 1024;
const TIMEOUT_NS: usize = 20_000_000_000;

struct Session {
    client: ServiceClient<Socket>,
    bell: Event,
    pool: MemoryPool,
}

struct Connection {
    id: u32,
    region: Arc<SharedVmo>,
    event: Event,
}

impl Session {
    /// with room for one connection
    fn connect() -> Result<Self, Error> {
        let mut client = ServiceClient::connect(NETWORK_SERVICE)?;
        let session = client.session_handle()?;
        let pool = MemoryPool::create(env::memory_pool(), region::LEN)?;
        let bell = Event::create()?;
        let hello = Hello {
            version: VERSION,
            pool: offer_handle(session, pool.handle(), POOL_RIGHTS)?,
            bell: offer_handle(session, bell.handle(), BELL_RIGHTS)?,
        };
        client.call(OP_HELLO, Some(&hello.encode()?))?;
        Ok(Self { client, bell, pool })
    }

    fn close(&mut self, id: u32) -> Result<(), Error> {
        self.client.call(OP_CLOSE, Some(&encode_u64_value(u64::from(id))))?;
        Ok(())
    }

    fn wait_reclaimed(&self) -> Result<(), Error> {
        let deadline = get_monotonic_time()? + 2_000_000_000;
        loop {
            if self.pool.allocate(region::LEN).is_ok() {
                return Ok(());
            }
            if get_monotonic_time()? >= deadline {
                return Err(Error::application("connection region still charged".into()));
            }
            thread::sleep(Duration::from_millis(5));
        }
    }

    fn open(&mut self, host: &str, port: u16) -> Result<Connection, Error> {
        let session = self.client.session_handle()?;
        let event = Event::create()?;
        let offer = offer_handle(session, event.handle(), EVENT_RIGHTS)?;
        let request = Open { host: host.into(), port, event: offer }.encode()?;
        let opened = Opened::decode(self.client.call(OP_OPEN, Some(&request))?.bytes())?;
        let vmo = accept_handle(session, opened.region, REGION_RIGHTS)?;
        let region = Arc::new(SharedVmo::from_vmo(Vmo::from_handle(vmo.into_id(), region::LEN), env::self_handle())?);
        Ok(Connection { id: opened.id, region, event })
    }
}

impl Connection {
    fn state(&self) -> ConnectionState {
        ConnectionState::from_word(self.region.atomic::<AtomicU32>(region::STATE).load(Ordering::Acquire))
    }

    /// waits for the connection attempt to end
    fn outcome(&self) -> Result<ConnectionState, Error> {
        let deadline = get_monotonic_time()? + TIMEOUT_NS;
        if wait_until(self.event.handle(), READABLE | WRITABLE, deadline)?.is_empty() {
            return Err(Error::application("connection attempt timed out".into()));
        }
        Ok(self.state())
    }
}

pub fn network_test() -> Result<(), Error> {
    // a real lookup, unlike the address below
    let mut lookup = Session::connect()?;
    let unknown = lookup.open("vespertine.invalid", CLOSED_PORT)?;
    assert_eq!(unknown.outcome()?, ConnectionState::Failed(Failure::HostNotFound));

    let mut session = Session::connect()?;
    let refused = session.open(HOST, CLOSED_PORT)?;
    assert_eq!(refused.outcome()?, ConnectionState::Failed(Failure::Refused));

    // the pool is spent
    assert!(session.open(HOST, CLOSED_PORT).is_err());

    // closing twice fails, and neither failure ended the session
    let id = encode_u64_value(u64::from(refused.id));
    session.client.call(OP_CLOSE, Some(&id))?;
    assert!(session.client.call(OP_CLOSE, Some(&id)).is_err());
    Ok(())
}

/// needs an echo server on the host's port 9500
pub fn network_echo_test() -> Result<(), Error> {
    let mut session = Session::connect()?;
    let connection = session.open(HOST, ECHO_PORT)?;
    let mut send = Producer::new(Arc::clone(&connection.region), SEND);
    let mut receive = Consumer::new(Arc::clone(&connection.region), RECEIVE);
    let data: Vec<u8> = (0..ECHO_LEN).map(|index| (index % 251) as u8).collect();
    let mut buf = [0; 4096];
    let (mut sent, mut received) = (0, 0);
    let deadline = get_monotonic_time()? + TIMEOUT_NS;

    loop {
        // cleared before looking, so a change after this raises it again
        connection.event.clear()?;
        let state = connection.state();
        if let ConnectionState::Failed(failure) = state {
            return Err(failure.into());
        }

        let written = send.write(&data[sent..])?;
        sent += written;
        if written > 0 && sent == ECHO_LEN {
            connection.region.atomic::<AtomicU32>(region::SEND_FINISHED).store(1, Ordering::Release);
        }
        let read = receive.read(&mut buf)?;
        assert!(data[received..].starts_with(&buf[..read]));
        received += read;

        if written + read > 0 {
            session.bell.update(BELL, Signal::new())?;
        } else if state == ConnectionState::Finished {
            break;
        } else if wait_until(connection.event.handle(), READABLE | WRITABLE, deadline)?.is_empty() {
            return Err(Error::application("the echo stalled".into()));
        }
    }
    assert_eq!(received, ECHO_LEN);
    Ok(())
}

fn wait_progress(connection: &Connection, deadline: usize) -> Result<(), Error> {
    if wait_until(connection.event.handle(), READABLE | WRITABLE, deadline)?.is_empty() {
        return Err(Error::application("network test timed out".into()));
    }
    Ok(())
}

/// Fill each receive ring to window granularity, prove another connection can still make progress,
/// then read every byte including the part that could only arrive after reopening the window.
pub fn network_stall_test() -> Result<(), Error> {
    let data: Vec<u8> = (0..STALL_LEN).map(|index| (index % 251) as u8).collect();
    let mut stalled = Vec::new();
    for _ in 0..STALLED {
        let mut session = Session::connect()?;
        let connection = session.open(HOST, ECHO_PORT)?;
        let mut send = Producer::new(Arc::clone(&connection.region), SEND);
        let mut sent = 0;
        let deadline = get_monotonic_time()? + TIMEOUT_NS;
        loop {
            connection.event.clear()?;
            if let ConnectionState::Failed(failure) = connection.state() {
                return Err(failure.into());
            }
            let written = send.write(&data[sent..])?;
            sent += written;
            if written > 0 {
                if sent == data.len() {
                    connection.region.atomic::<AtomicU32>(region::SEND_FINISHED).store(1, Ordering::Release);
                }
                session.bell.update(BELL, Signal::new())?;
                continue;
            }
            let echoed = connection.region.atomic::<AtomicU32>(region::RECEIVE_TAIL).load(Ordering::Acquire) as usize;
            // With TCP_RCV_SCALE=3 the advertised window reaches zero with 0..7 bytes free.
            if sent == data.len() && (region::RECEIVE_LEN - 7..=region::RECEIVE_LEN).contains(&echoed) {
                break;
            }
            wait_progress(&connection, deadline)?;
        }
        stalled.push((session, connection));
    }
    network_echo_test()?;
    for (session, connection) in stalled {
        let mut receive = Consumer::new(Arc::clone(&connection.region), RECEIVE);
        let mut buf = [0; 4096];
        let mut received = 0;
        let deadline = get_monotonic_time()? + TIMEOUT_NS;
        loop {
            connection.event.clear()?;
            let state = connection.state();
            if let ConnectionState::Failed(error) = state {
                return Err(error.into());
            }
            let count = receive.read(&mut buf)?;
            if count != 0 {
                assert!(data[received..].starts_with(&buf[..count]));
                received += count;
                session.bell.update(BELL, Signal::new())?;
            } else if state == ConnectionState::Finished {
                assert_eq!(received, data.len());
                break;
            } else {
                wait_progress(&connection, deadline)?;
            }
        }
    }
    Ok(())
}

/// Requires an unused address on the guest subnet so ARP keeps the connect pending.
pub fn network_cancel_test() -> Result<(), Error> {
    let mut session = Session::connect()?;
    let connection = session.open("10.0.2.254", ECHO_PORT)?;
    thread::sleep(Duration::from_millis(50));
    assert_eq!(connection.state(), ConnectionState::Connecting);
    session.close(connection.id)?;
    drop(connection);
    session.wait_reclaimed()
}

/// More than a session's record limit, with a pool sized for exactly one mapping.
pub fn network_reuse_test() -> Result<(), Error> {
    let mut session = Session::connect()?;
    for _ in 0..70 {
        let connection = session.open(HOST, CLOSED_PORT)?;
        assert_eq!(connection.outcome()?, ConnectionState::Failed(Failure::Refused));
        let id = connection.id;
        drop(connection);
        // Even before CLOSE, the dead task should have released its mapping.
        session.wait_reclaimed()?;
        session.close(id)?;
    }
    Ok(())
}

/// The fixture sends FIN, waits, then aborts. Do not wake the sender with a bell.
pub fn network_reset_test() -> Result<(), Error> {
    let mut session = Session::connect()?;
    let connection = session.open(HOST, 9501)?;
    let deadline = get_monotonic_time()? + TIMEOUT_NS;
    let mut eof = false;
    loop {
        connection.event.clear()?;
        match connection.state() {
            ConnectionState::Finished => eof = true,
            ConnectionState::Failed(Failure::Reset) => {
                assert!(eof);
                return Ok(());
            },
            ConnectionState::Failed(error) => return Err(error.into()),
            _ => {},
        }
        wait_progress(&connection, deadline)?;
    }
}

/// Deliberately omit the bell and SEND_FINISHED. CLOSE itself must drain the ring.
/// A separate connection asks the fixture whether it got the exact payload and EOF.
pub fn network_drain_test() -> Result<(), Error> {
    let mut session = Session::connect()?;
    let connection = session.open(HOST, 9502)?;
    assert_eq!(connection.outcome()?, ConnectionState::Open);
    let token = get_monotonic_time()?.to_le_bytes();
    let mut data: Vec<u8> = (0..region::SEND_LEN).map(|i| (i % 251) as u8).collect();
    data[..8].copy_from_slice(&token);
    let mut send = Producer::new(Arc::clone(&connection.region), SEND);
    assert_eq!(send.write(&data)?, data.len());
    session.close(connection.id)?;
    drop((send, connection));
    let mut check = Session::connect()?;
    let receipt = check.open(HOST, 9503)?;
    let mut query = Producer::new(Arc::clone(&receipt.region), SEND);
    assert_eq!(query.write(&token)?, token.len());
    receipt.region.atomic::<AtomicU32>(region::SEND_FINISHED).store(1, Ordering::Release);
    check.bell.update(BELL, Signal::new())?;
    let mut receive = Consumer::new(Arc::clone(&receipt.region), RECEIVE);
    let deadline = get_monotonic_time()? + TIMEOUT_NS;
    loop {
        receipt.event.clear()?;
        let state = receipt.state();
        if let ConnectionState::Failed(error) = state {
            return Err(error.into());
        }
        let mut reply = [0];
        if receive.read(&mut reply)? == 1 {
            assert_eq!(reply, [1]);
            return Ok(());
        }
        assert_ne!(state, ConnectionState::Finished);
        wait_progress(&receipt, deadline)?;
    }
}

pub fn network_client_test() -> Result<(), Error> {
    use vstd::net::{
        Network,
        TcpStream,
    };
    use vstd::{
        Read,
        Write,
    };

    fn shared<T: Send + Sync>() {}

    shared::<Network>();
    shared::<TcpStream>();

    let net = Network::connect()?;

    assert!(matches!(
        net.open(HOST, CLOSED_PORT),
        Err(e) if e.kind == vstd::ErrorKind::ConnectionRefused
    ));

    let stream = net.open(HOST, ECHO_PORT)?;

    drop(net);

    let writer = stream.clone();

    assert!(matches!(
        stream.try_read(&mut [0; 1]),
        Err(e) if e.is_would_block()
    ));

    writer.write_all(b"hello from Vespertine")?;

    writer.finish()?;
    stream.finish()?;

    assert!(stream.try_write(b"late").is_err());

    drop(writer);

    assert_eq!(stream.read_to_end()?, b"hello from Vespertine",);

    assert_eq!(stream.read(&mut [0; 1])?, 0,);

    Ok(())
}

pub fn network_std_test() -> Result<(), Error> {
    let unknown = ("vespertine.invalid", ECHO_PORT).to_socket_addrs().unwrap_err();
    assert_eq!(unknown.kind(), io::ErrorKind::NotFound);
    let refused = StdTcpStream::connect((HOST, CLOSED_PORT)).unwrap_err();
    assert_eq!(refused.kind(), io::ErrorKind::ConnectionRefused);

    let peer: SocketAddr = format!("{HOST}:{ECHO_PORT}").parse().unwrap();
    let mut stream = StdTcpStream::connect_timeout(&peer, Duration::from_secs(10))?;
    assert_eq!(stream.peer_addr()?, peer);
    let local = stream.local_addr()?;
    assert!(!local.ip().is_unspecified() && local.port() != 0);

    stream.set_nodelay(true)?;
    assert!(stream.nodelay()?);

    let mut byte = [0];
    stream.set_nonblocking(true)?;
    assert_eq!(stream.read(&mut byte).unwrap_err().kind(), io::ErrorKind::WouldBlock);
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(Duration::from_millis(100)))?;
    assert_eq!(stream.read(&mut byte).unwrap_err().kind(), io::ErrorKind::TimedOut);
    stream.set_read_timeout(Some(Duration::from_secs(20)))?;

    let sent: Vec<u8> = (0..ECHO_LEN).map(|i| (i % 251) as u8).collect();
    let mut received = Vec::new();
    let mut writer = stream.try_clone()?;
    thread::scope(|scope| {
        let writing = scope.spawn(|| {
            writer.write_all(&sent)?;
            writer.shutdown(Shutdown::Write)
        });
        stream.read_to_end(&mut received)?;
        writing.join().unwrap()
    })?;
    assert!(received == sent);
    assert_eq!(stream.write(&[0]).unwrap_err().kind(), io::ErrorKind::BrokenPipe);
    Ok(())
}
