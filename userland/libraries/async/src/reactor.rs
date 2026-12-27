use std::cell::RefCell;
use std::task::Waker;

use vespertine_abi::{
    HandleID,
    PortEvent,
    PortEventKind,
    Signal,
};
use vstd::port::{
    Port,
    Subscription,
};
use vstd::{
    StdResult,
    env,
};

const BATCH: usize = 64;
const EMPTY: PortEvent = PortEvent { cookie: 0, observed: Signal::new(), kind: PortEventKind::Signaled };

/// a slot index plus the generation it was handed out at
/// a cookie from an older generation is ignored
#[derive(Debug, Clone, Copy)]
pub(crate) struct Key {
    index: u32,
    generation: u32,
}

impl Key {
    fn cookie(self) -> u64 { (u64::from(self.generation) << 32) | u64::from(self.index) }

    fn from_cookie(cookie: u64) -> Self { Self { index: cookie as u32, generation: (cookie >> 32) as u32 } }
}

struct Waiting {
    _subscription: Subscription,
    waker: Waker,
}

struct Slot {
    generation: u32,
    waiting: Option<Waiting>,
}

pub(crate) struct Reactor {
    port: Port,
    slots: RefCell<Vec<Slot>>,
    free: RefCell<Vec<u32>>,
}

impl Reactor {
    pub(crate) fn new(capacity: usize) -> StdResult<Self> {
        Ok(Self { port: Port::new(env::memory_pool(), capacity)?, slots: RefCell::new(Vec::new()), free: RefCell::new(Vec::new()) })
    }

    pub(crate) fn register(&self, source: HandleID, signals: Signal, waker: &Waker) -> StdResult<Key> {
        let mut slots = self.slots.borrow_mut();
        let reused = self.free.borrow_mut().pop();
        let index = reused.unwrap_or_else(|| {
            slots.push(Slot { generation: 0, waiting: None });
            (slots.len() - 1) as u32
        });
        let key = Key { index, generation: slots[index as usize].generation };
        match self.port.subscribe(source, signals, key.cookie()) {
            Ok(subscription) => {
                slots[index as usize].waiting = Some(Waiting { _subscription: subscription, waker: waker.clone() });
                Ok(key)
            },
            Err(error) => {
                self.free.borrow_mut().push(index);
                Err(error.into())
            },
        }
    }

    /// true while 'key' has not fired. refreshes its waker
    pub(crate) fn rearm(&self, key: Key, waker: &Waker) -> bool {
        let mut slots = self.slots.borrow_mut();
        let Some(slot) = slots.get_mut(key.index as usize).filter(|slot| slot.generation == key.generation) else { return false };
        let Some(waiting) = slot.waiting.as_mut() else { return false };
        if !waiting.waker.will_wake(waker) {
            waiting.waker = waker.clone();
        }
        true
    }

    pub(crate) fn cancel(&self, key: Key) { drop(self.take(key)); }

    pub(crate) fn wait(&self, deadline_ns: u64) -> StdResult<()> {
        let mut events = [EMPTY; BATCH];
        let count = self.port.wait_until(&mut events, deadline_ns)?;
        for event in &events[..count] {
            if let Some(waiting) = self.take(Key::from_cookie(event.cookie)) {
                waiting.waker.wake();
            }
        }
        Ok(())
    }

    fn take(&self, key: Key) -> Option<Waiting> {
        let mut slots = self.slots.borrow_mut();
        let slot = slots.get_mut(key.index as usize).filter(|slot| slot.generation == key.generation)?;
        let waiting = slot.waiting.take()?;
        slot.generation = slot.generation.wrapping_add(1);
        self.free.borrow_mut().push(key.index);
        Some(waiting)
    }
}
