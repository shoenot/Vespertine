use alloc::collections::BTreeMap;
use alloc::vec::Vec;
use core::cell::{
    Cell,
    RefCell,
};
use core::future::Future;
use core::pin::Pin;
use core::task::{
    Context,
    Poll,
    Waker,
};

use vstd::StdResult;
use vstd::time::get_monotonic_time;

use crate::Handle;

/// ordered by deadline then seq
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct TimerKey {
    deadline: u64,
    seq: u64,
}

pub(crate) struct Timers {
    entries: RefCell<BTreeMap<TimerKey, Waker>>,
    next_seq: Cell<u64>,
}

impl Timers {
    pub(crate) fn new() -> Self { Self { entries: RefCell::new(BTreeMap::new()), next_seq: Cell::new(0) } }

    fn insert(&self, deadline: u64, waker: &Waker) -> TimerKey {
        let seq = self.next_seq.get();
        self.next_seq.set(seq + 1);
        let key = TimerKey { deadline, seq };
        self.entries.borrow_mut().insert(key, waker.clone());
        key
    }

    fn rearm(&self, key: TimerKey, waker: &Waker) -> bool {
        match self.entries.borrow_mut().get_mut(&key) {
            Some(stored) => {
                if !stored.will_wake(waker) {
                    *stored = waker.clone();
                }
                true
            },
            None => false,
        }
    }

    fn remove(&self, key: TimerKey) { self.entries.borrow_mut().remove(&key); }

    pub(crate) fn next_deadline(&self) -> Option<u64> { self.entries.borrow().first_key_value().map(|(key, _)| key.deadline) }

    pub(crate) fn fire(&self, now: u64) -> bool {
        let mut due = Vec::new();
        {
            let mut entries = self.entries.borrow_mut();
            while let Some(entry) = entries.first_entry() {
                if entry.key().deadline > now {
                    break;
                }
                due.push(entry.remove());
            }
        }
        let fired = !due.is_empty();
        for waker in due {
            waker.wake();
        }
        fired
    }
}

pub struct Sleep<'a> {
    handle: &'a Handle,
    duration: u64,
    /// resolved on first poll for 'sleep', so the wait counts from the first await, not from construction
    deadline: Option<u64>,
    key: Option<TimerKey>,
}

impl Future for Sleep<'_> {
    type Output = StdResult<()>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let this = self.get_mut();
        let now = match get_monotonic_time() {
            Ok(now) => now as u64,
            Err(error) => return Poll::Ready(Err(error)),
        };
        let deadline = *this.deadline.get_or_insert(now.saturating_add(this.duration));
        let timers = &this.handle.inner.timers;

        if now >= deadline {
            if let Some(key) = this.key.take() {
                timers.remove(key);
            }
            return Poll::Ready(Ok(()));
        }
        match this.key {
            Some(key) if timers.rearm(key, cx.waker()) => {},
            _ => this.key = Some(timers.insert(deadline, cx.waker())),
        }
        Poll::Pending
    }
}

impl Drop for Sleep<'_> {
    fn drop(&mut self) {
        if let Some(key) = self.key.take() {
            self.handle.inner.timers.remove(key);
        }
    }
}

impl Handle {
    pub fn sleep(&self, duration_ns: u64) -> Sleep<'_> { Sleep { handle: self, duration: duration_ns, deadline: None, key: None } }

    /// 'deadline_ns' is absolute uptime, as from get_monotonic_time
    pub fn sleep_until(&self, deadline_ns: u64) -> Sleep<'_> { Sleep { handle: self, duration: 0, deadline: Some(deadline_ns), key: None } }
}
