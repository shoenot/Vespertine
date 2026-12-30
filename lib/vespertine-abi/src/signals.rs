use crate::{
    AccessRights,
    HandleID,
    bitflags,
};

bitflags! {
    #[repr(C)]
    pub struct Signal: u32 {
        const READABLE    = 1 << 0;
        const WRITABLE    = 1 << 1;
        const PEER_CLOSED = 1 << 2;
        const TERMINATED  = 1 << 3;
        const USER_0      = 1 << 4;
        const USER_1      = 1 << 5;
        const USER_2      = 1 << 6;
        const CONNECTABLE = 1 << 7;
    }
}

#[repr(C)]
#[derive(Debug, Clone)]
pub struct WaitItem {
    pub handle: HandleID,
    pub signal: Signal,
    pub pending: Signal,
}

#[repr(u32)]
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum PortEventKind {
    Signaled = 0,
    Retired = 1, // source was destroyed, subscription wont fire again
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct PortEvent {
    pub cookie: u64,
    pub observed: Signal,
    pub kind: PortEventKind,
}

const _: () = assert!(size_of::<PortEvent>() == 16);

pub const fn wait_rights(signal: &Signal) -> AccessRights {
    let s = *signal;
    let user = Signal::USER_0.0 | Signal::USER_1.0 | Signal::USER_2.0;
    let mut r = AccessRights::new();
    if s.contains(Signal::WRITABLE) {
        r = r.union(AccessRights::WRITE)
    }
    if s.contains(Signal::READABLE) || s.contains(Signal::TERMINATED) || s.contains(Signal::CONNECTABLE) || s.0 & user != 0 || s.0 == 0 {
        r = r.union(AccessRights::READ)
    }
    r
}
