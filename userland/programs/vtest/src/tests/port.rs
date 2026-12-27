use vespertine_abi::{
    Invocation,
    PortEvent,
    PortEventKind,
    Signal,
};
use vstd::port::Port;
use vstd::socket::Socket;
use vstd::{
    Error,
    Read,
    Write,
    env,
};

/// a deadline already past: one delivery pass, never blocks
const POLL: u64 = 0;

/// non-zero, so it lands in .rodata: user-range and mapped, but read-only
static READ_ONLY: [u8; 64] = [0xA5; 64];

pub fn port_tests() -> Result<(), Error> {
    level_refires()?;
    closing_subscription_stops_it()?;
    closed_source_retires()?;
    copy_fault_keeps_events()?;
    Ok(())
}

fn failed(what: &str) -> Error { Error::unknown(format!("port: {what}")) }

fn blank() -> PortEvent { PortEvent { cookie: 0, observed: Signal(0), kind: PortEventKind::Signaled } }

fn poll(port: &Port) -> Result<Option<PortEvent>, Error> {
    let mut events = [blank(); 4];
    match port.wait_until(&mut events, POLL)? {
        0 => Ok(None),
        1 => Ok(Some(events[0])),
        _ => Err(failed("expected at most one event")),
    }
}

/// level-triggered: delivered on every wait while the data sits unread, gone once drained
fn level_refires() -> Result<(), Error> {
    let port = Port::new(env::memory_pool(), 4)?;
    let (a, b) = Socket::new_pair()?;
    let _sub = port.subscribe(b.handle(), Signal::READABLE, 7)?;
    if poll(&port)?.is_some() {
        return Err(failed("idle socket reported ready"));
    }

    a.write_all(b"x")?;
    for _ in 0..2 {
        let event = poll(&port)?.ok_or_else(|| failed("readable socket not reported"))?;
        if event.cookie != 7 || event.kind != PortEventKind::Signaled || !event.observed.contains(Signal::READABLE) {
            return Err(failed("wrong event for readable socket"));
        }
    }

    let mut byte = [0];
    b.read_exact(&mut byte)?;
    if poll(&port)?.is_some() {
        return Err(failed("drained socket still reported"));
    }
    Ok(())
}

/// closing a subscription stops its events and gives its capacity slot back
fn closing_subscription_stops_it() -> Result<(), Error> {
    let port = Port::new(env::memory_pool(), 2)?;
    let (a, b) = Socket::new_pair()?;
    let first = port.subscribe(b.handle(), Signal::READABLE, 1)?;
    let _second = port.subscribe(b.handle(), Signal::READABLE, 2)?;
    if port.subscribe(b.handle(), Signal::READABLE, 3).is_ok() {
        return Err(failed("subscribed past capacity"));
    }

    a.write_all(b"x")?;
    drop(first);
    let mut events = [blank(); 4];
    let count = port.wait_until(&mut events, POLL)?;
    if events[..count].iter().any(|event| event.cookie == 1) {
        return Err(failed("closed subscription still delivered"));
    }
    if !events[..count].iter().any(|event| event.cookie == 2) {
        return Err(failed("live subscription missed"));
    }

    let _third = port.subscribe(b.handle(), Signal::READABLE, 3)?;
    Ok(())
}

/// the peer stays open, so only the endpoint's own close can retire the subscription
fn closed_source_retires() -> Result<(), Error> {
    let port = Port::new(env::memory_pool(), 2)?;
    let (_a, b) = Socket::new_pair()?;
    let _sub = port.subscribe(b.handle(), Signal::READABLE, 9)?;
    drop(b);

    let event = poll(&port)?.ok_or_else(|| failed("closed source not retired"))?;
    if event.cookie != 9 || event.kind != PortEventKind::Retired {
        return Err(failed("wrong event for closed source"));
    }
    if poll(&port)?.is_some() {
        return Err(failed("retired subscription fired again"));
    }
    Ok(())
}

/// a wait whose output copy faults must leave the event queued for the next wait
fn copy_fault_keeps_events() -> Result<(), Error> {
    let port = Port::new(env::memory_pool(), 2)?;
    let (a, b) = Socket::new_pair()?;
    let _sub = port.subscribe(b.handle(), Signal::READABLE, 5)?;
    a.write_all(b"x")?;

    let op = Invocation::Take { buffer_ptr: READ_ONLY.as_ptr() as usize, item_len: size_of::<PortEvent>(), max: 1, deadline_ns: POLL };
    if vsys::sys_invoke(port.handle(), &op).is_ok() {
        return Err(failed("wait into read-only memory succeeded"));
    }

    let event = poll(&port)?.ok_or_else(|| failed("faulted wait consumed the event"))?;
    if event.cookie != 5 {
        return Err(failed("wrong event after faulted wait"));
    }
    Ok(())
}
