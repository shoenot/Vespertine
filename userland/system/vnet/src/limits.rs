use alloc::rc::Rc;
use core::cell::Cell;

pub const MAX_SESSIONS: usize = 64;
const PER_SESSION: usize = 64;
// keep headroom in the 256-pcb pool for closing connections and future listeners.
const ACTIVE: usize = 192;

struct Limit {
    available: Cell<usize>,
}
impl Limit {
    fn new(count: usize) -> Rc<Self> { Rc::new(Self { available: Cell::new(count) }) }
    fn acquire(self: &Rc<Self>) -> Option<Permit> {
        self.available.set(self.available.get().checked_sub(1)?);
        Some(Permit(Rc::clone(self)))
    }
}
pub struct Permit(Rc<Limit>);
impl Drop for Permit {
    fn drop(&mut self) { self.0.available.set(self.0.available.get() + 1); }
}

pub struct Limits {
    sessions: Rc<Limit>,
    active: Rc<Limit>,
}
impl Limits {
    pub fn new() -> Self { Self { sessions: Limit::new(MAX_SESSIONS), active: Limit::new(ACTIVE) } }
    pub fn session(&self) -> Option<SessionBudget> {
        Some(SessionBudget {
            session: Rc::new(self.sessions.acquire()?),
            records: Limit::new(PER_SESSION),
            active: Rc::clone(&self.active),
        })
    }
}
pub struct SessionBudget {
    session: Rc<Permit>,
    records: Rc<Limit>,
    active: Rc<Limit>,
}
pub struct Record {
    _session: Rc<Permit>,
    _record: Permit,
}
impl SessionBudget {
    // the record survives until both close and task exit. active capacity returns at task exit
    pub fn reserve(&self) -> Option<(Record, Permit)> {
        Some((Record { _session: Rc::clone(&self.session), _record: self.records.acquire()? }, self.active.acquire()?))
    }
}
