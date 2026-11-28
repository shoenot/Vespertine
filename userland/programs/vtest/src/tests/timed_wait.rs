use vespertine_abi::{AccessRights, HandleID, Invocation, Signal, WaitItem, WaitOp};
use vrt::{syscall::{SysError, sys_invoke, sys_write_bytes}, thread};
use vstd::{Error, Read, Write, clock::Time, env, socket::Socket};

const MS: usize = 1_000_000;
const READABLE: Signal = Signal::READABLE;

fn readable(handle: HandleID) -> WaitItem {
    WaitItem { handle, signal: READABLE, pending: Signal(0) }
}

fn wait(items: &mut [WaitItem], timeout_ns: usize) -> Result<usize, SysError> {
    let op = Invocation::Wait(WaitOp::ManyTimed {
        items_ptr: items.as_mut_ptr() as usize,
        count: items.len(),
        timeout_ns,
    });
    sys_invoke(env::self_handle(), &op)
}

fn now_ns() -> u128 {
    let (seconds, nanos) = Time::now();
    seconds as u128 * 1_000_000_000 + nanos as u128
}

pub fn timed_wait_test() -> Result<(), Error> {
    let (reader, writer) = Socket::new_pair()?;
    let (idle, _idle_peer) = Socket::new_pair()?;
    let mut items = [readable(reader.handle()), readable(idle.handle())];

    writer.write_all(b"x")?;
    items[1].pending = READABLE;
    assert_eq!(wait(&mut items, 0)?, 1);
    assert_eq!(items[0].pending, READABLE);
    assert_eq!(items[1].pending, Signal(0));

    let mut byte = [0];
    reader.read_exact(&mut byte)?;
    assert_eq!(byte, *b"x");

    let start = now_ns();
    assert_eq!(wait(&mut items, 20 * MS)?, 0);
    assert_eq!(items[0].pending, Signal(0));
    assert_eq!(items[1].pending, Signal(0));
    assert!(now_ns().saturating_sub(start) >= (15 * MS) as u128);

    let start = now_ns();
    assert_eq!(wait(&mut [], 20 * MS)?, 0);
    assert!(now_ns().saturating_sub(start) >= (15 * MS) as u128);

    let worker = thread::spawn(move || {
        Time::sleep_ms(25).expect("sleep before socket write");
        writer.write_all(b"y").expect("write to waiting socket");
    })?;
    let start = now_ns();
    assert_eq!(wait(&mut items, 2_000 * MS)?, 1);
    assert!(now_ns().saturating_sub(start) < (1_500 * MS) as u128);
    assert_eq!(items[0].pending, READABLE);
    assert_eq!(items[1].pending, Signal(0));
    reader.read_exact(&mut byte)?;
    assert_eq!(byte, *b"y");
    assert_eq!(worker.join()?, 0);

    write_only_readiness()
}

fn write_only_readiness() -> Result<(), Error> {
    let (reader, writer) = Socket::new_pair()?;
    let restricted = vstd::proc::push_handle(
        env::self_handle(), writer.handle(), AccessRights::WRITE,
    )?;
    let writer = Socket::from_handle(restricted);
    writer.set_nonblocking(true)?;

    let mut items = [WaitItem {
        handle: writer.handle(),
        signal: Signal::WRITABLE | Signal::PEER_CLOSED,
        pending: Signal(0),
    }];

    assert_eq!(wait(&mut items, 0)?, 1);
    assert_eq!(items[0].pending, Signal::WRITABLE);

    items[0].signal = Signal::READABLE;
    assert_eq!(wait(&mut items, 0), Err(SysError::AccessDenied));
    items[0].signal = Signal::WRITABLE | Signal::PEER_CLOSED;

    let chunk = [0u8; 1024];
    loop {
        match sys_write_bytes(writer.handle(), &chunk) {
            Ok(1..) => {}
            Err(SysError::WouldBlock) => break,
            result => panic!("unexpected result while filling socket: {result:?}"),
        }
    }
    assert_eq!(wait(&mut items, 0)?, 0);
    assert_eq!(items[0].pending, Signal(0));

    reader.read_exact(&mut [0u8; 1])?;
    assert_eq!(wait(&mut items, 0)?, 1);
    assert_eq!(items[0].pending, Signal::WRITABLE);

    drop(reader);
    assert_eq!(wait(&mut items, 0)?, 1);
    assert_eq!(items[0].pending, Signal::PEER_CLOSED);
    assert_eq!(
        sys_write_bytes(writer.handle(), b"x"),
        Err(SysError::UnsupportedOperation),
    );
    Ok(())
}
