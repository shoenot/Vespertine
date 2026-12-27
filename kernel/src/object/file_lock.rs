use alloc::vec::Vec;
use core::future::poll_fn;
use core::task::Poll;

use crate::executor::waiter::{
    AsyncWaiter,
    WaiterList,
    wake_all,
};
use crate::sync::IrqTicketLock;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LockKind {
    Shared,
    Exclusive,
}

#[derive(Debug)]
struct Holder {
    owner: usize,
    kind: LockKind,
}

#[derive(Debug)]
struct State {
    holders: Vec<Holder>,
    waiters: WaiterList,
}

/// the advisory locks on one file. each open of the file is an owner and holds at most one
#[derive(Debug)]
pub struct FileLocks(IrqTicketLock<State>);

impl State {
    fn try_acquire(&mut self, owner: usize, kind: LockKind) -> bool {
        let blocked = |holder: &Holder| holder.owner != owner && (kind == LockKind::Exclusive || holder.kind == LockKind::Exclusive);
        if self.holders.iter().any(blocked) {
            return false;
        }
        match self.holders.iter_mut().find(|holder| holder.owner == owner) {
            Some(holder) => holder.kind = kind,
            None => self.holders.push(Holder { owner, kind }),
        }
        true
    }

    fn release(&mut self, owner: usize) -> bool {
        let before = self.holders.len();
        self.holders.retain(|holder| holder.owner != owner);
        self.holders.len() != before
    }
}

impl FileLocks {
    pub const fn new() -> Self { Self(IrqTicketLock::new(State { holders: Vec::new(), waiters: WaiterList::new() })) }

    /// a lock the owner already has gets converted, and stays as it is if that fails
    pub fn try_acquire(&self, owner: usize, kind: LockKind) -> bool {
        let wakers = {
            let mut state = self.0.lock();
            if !state.try_acquire(owner, kind) {
                return false;
            }
            // exclusive to shared lets other shared owners in
            if kind == LockKind::Shared { state.waiters.take_wakers() } else { Vec::new() }
        };
        wake_all(wakers);
        true
    }

    /// gives up the owner's current lock first, as two owners converting to exclusive would wait for each other
    pub async fn acquire(&self, owner: usize, kind: LockKind) {
        self.release(owner);
        let waiter = AsyncWaiter::new();
        poll_fn(|cx| {
            let mut state = self.0.lock();
            if state.try_acquire(owner, kind) {
                return Poll::Ready(());
            }
            state.waiters.register(&waiter, cx.waker());
            Poll::Pending
        })
        .await;
    }

    pub fn release(&self, owner: usize) {
        let wakers = {
            let mut state = self.0.lock();
            if !state.release(owner) {
                return;
            }
            state.waiters.take_wakers()
        };
        wake_all(wakers);
    }
}
