use alloc::vec::Vec;
use vespertine_abi::{HandleID, PortEvent, PortEventKind, Signal};
use vstd::{StdResult, interrupt::Interrupt, port::{Port, Subscription}};



const BATCH: usize = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Token(usize);

#[derive(Debug, Clone, Copy)]
pub enum EventKind {
    /// deliveries since the last take
    Interrupt(u64),
    Signaled(Signal),
    /// source was destroyed, token never fires again
    Retired,
}

#[derive(Debug, Clone, Copy)]
pub struct Event {
    pub token: Token,
    pub kind: EventKind,
}

enum Source {
    Interrupt(Interrupt),
    Handle,
    Retired,
}

struct Slot {
    // declared first so it's dropped first: unbind, then close the source
    subscription: Option<Subscription>,
    source: Source,
}

pub struct EventLoop {
    port: Port,
    slots: Vec<Slot>,
    raw: [PortEvent; BATCH],
}

pub struct Events {
    items: [Option<Event>; BATCH],
    len: usize,
}

impl IntoIterator for Events {
    type Item = Event;
    type IntoIter = core::iter::Flatten<core::array::IntoIter<Option<Event>, BATCH>>;

    fn into_iter(self) -> Self::IntoIter { self.items.into_iter().flatten() }
}

impl EventLoop {
    pub fn new(capacity: usize) -> StdResult<Self> {
        let empty = PortEvent { cookie: 0, observed: Signal::new(), kind: PortEventKind::Signaled };
        Ok(Self { port: Port::new(capacity)?, slots: Vec::new(), raw: [empty; BATCH] })
    }

    pub fn add_interrupt(&mut self, interrupt: Interrupt) -> StdResult<Token> {
        let handle = interrupt.handle();
        self.add_source(handle, Signal::READABLE, Source::Interrupt(interrupt))
    }

    pub fn add(&mut self, handle: HandleID, signals: Signal) -> StdResult<Token> {
        self.add_source(handle, signals, Source::Handle)
    }

    fn add_source(&mut self, handle: HandleID, signals: Signal, source: Source) -> StdResult<Token> {
        let token = Token(self.slots.len());
        let subscription = self.port.subscribe(handle, signals, token.0 as u64)?;
        self.slots.push(Slot { subscription: Some(subscription), source });
        Ok(token)
    }

    /// deadline_ns is absolute monotonic time: 0 polls, NO_DEADLINE blocks.
    /// empty on timeout
    pub fn wait(&mut self, deadline_ns: u64) -> StdResult<Events> {
        let count = self.port.wait_until(&mut self.raw, deadline_ns)?;
        let mut events = Events { items: [None; BATCH], len: 0 };
        for raw in &self.raw[..count] {
            let index = raw.cookie as usize;
            let Some(slot) = self.slots.get_mut(index) else { continue };
            let kind = match (raw.kind, &slot.source) {
                (_, Source::Retired) => continue,
                (PortEventKind::Retired, _) => {
                    slot.subscription = None;
                    slot.source = Source::Retired;
                    EventKind::Retired
                },
                (PortEventKind::Signaled, Source::Interrupt(interrupt)) => match interrupt.take()? {
                    0 => continue,
                    deliveries => EventKind::Interrupt(deliveries),
                },
                (PortEventKind::Signaled, Source::Handle) => EventKind::Signaled(raw.observed),
            };
            events.items[events.len] = Some(Event { token: Token(index), kind });
            events.len += 1;
        }
        Ok(events)
    }
}
