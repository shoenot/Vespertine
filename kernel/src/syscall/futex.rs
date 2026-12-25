use alloc::collections::btree_map::BTreeMap;
use alloc::collections::vec_deque::VecDeque;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::future::poll_fn;
use core::pin::Pin;
use core::sync::atomic::{
    AtomicBool,
    Ordering,
};
use core::task::{
    Poll,
    Waker,
};

use hal::usercopy::{
    copy_from_user,
    load_user_u32_nofault,
};

use crate::executor::async_sleep::sleep_until_ticks;
use crate::executor::waiter::wake_all;
use crate::memory::vmm::USER_SPACE_LIMIT;
use crate::object::invoke::InvocationError;
use crate::sync::IrqTicketLock;
use crate::time::{get_time, uptime_deadline_ticks};

#[derive(Debug)]
struct Entry {
    selected: Arc<AtomicBool>,
    waker: Waker,
}

#[derive(Debug)]
pub struct FutexTable {
    queues: IrqTicketLock<BTreeMap<usize, VecDeque<Entry>>>,
}

struct Wait<'a> {
    table: &'a FutexTable,
    addr: usize,
    selected: Arc<AtomicBool>,
    queued: bool,
}

impl FutexTable {
    pub fn new() -> Self { Self { queues: IrqTicketLock::new(BTreeMap::new()) } }

    pub async fn wait(&self, addr: usize, expected: u32, deadline_ns: u64) -> Result<(), InvocationError> {
        validate_addr(addr)?;
        let deadline = (deadline_ns != u64::MAX).then(|| uptime_deadline_ticks(deadline_ns as usize));

        let mut timeout = deadline.map(sleep_until_ticks);
        let mut wait = Wait { table: self, addr, selected: Arc::new(AtomicBool::new(false)), queued: false };
        poll_fn(|cx| {
            if wait.queued {
                let mut queues = self.queues.lock();
                if wait.selected.load(Ordering::Acquire) { return Poll::Ready(Ok(())) };
                let entry = queues.get_mut(&addr).unwrap().iter_mut()
                    .find(|entry| Arc::ptr_eq(&entry.selected, &wait.selected))
                    .expect("unselected futex waiter missing from its queue");
                entry.waker.clone_from(cx.waker());
            } else {
                let mut queues = self.queues.lock();
                let Some(value) = load_user_u32_nofault(addr) else {
                    drop(queues);

                    // resolve demand faults outside the queue lock
                    let mut scratch = [0u8; 4];
                    if !copy_from_user(scratch.as_mut_ptr(), addr as *const u8, scratch.len()) {
                        return Poll::Ready(Err(InvocationError::InvalidPointer));
                    }
                    cx.waker().wake_by_ref();
                    return Poll::Pending;
                };

                if value != expected { return Poll::Ready(Ok(())) };
                if deadline.is_some_and(|end| get_time() >= end) {
                    return Poll::Ready(Err(InvocationError::TimedOut));
                }

                queues.entry(addr).or_default().push_back(Entry {
                    selected: Arc::clone(&wait.selected),
                    waker: cx.waker().clone(),
                });

                wait.queued = true;
            }

            if timeout.as_mut().is_some_and(|t| Pin::new(t).poll(cx).is_ready()) {
                return Poll::Ready(if wait.withdraw() {
                    Err(InvocationError::TimedOut)
                } else {
                    Ok(())
                });
            }

            Poll::Pending
        }).await
    }

    pub fn wake(&self, addr: usize, count: usize) -> Result<usize, InvocationError> {
        validate_addr(addr)?;

        let wakers = {
            let mut queues = self.queues.lock();
            let Some(queue) = queues.get_mut(&addr) else { return Ok(0) };
            let mut wakers = Vec::new();

            for _ in 0..count.min(queue.len()) {
                let entry = queue.pop_front().unwrap();
                entry.selected.store(true, Ordering::Release);
                wakers.push(entry.waker);
            }

            if queue.is_empty() {
                queues.remove(&addr);
            }

            wakers
        };
        let selected = wakers.len();
        wake_all(wakers);
        Ok(selected)
    }

    /// drops every queue. only for exec, once every thread that could be waiting is gone
    pub fn clear(&self) { self.queues.lock().clear(); }
}

impl Wait<'_> {
    /// returns true if this removed an unselected waiter
    fn withdraw(&mut self) -> bool {
        if !self.queued { return false };
        let mut queues = self.table.queues.lock();
        self.queued = false;
        if self.selected.load(Ordering::Acquire) { return false };
        let queue = queues
            .get_mut(&self.addr)
            .expect("missing futex queue");

        queue.retain(|entry| !Arc::ptr_eq(&entry.selected, &self.selected));
        if queue.is_empty() { queues.remove(&self.addr); };
        true
    }
}

impl Drop for Wait<'_> {
    fn drop(&mut self) {
        if self.queued && !self.selected.load(Ordering::Acquire) {
            self.withdraw();
        }
    }
}

fn validate_addr(addr: usize) -> Result<(), InvocationError> {
    if addr == 0 || addr.checked_add(3).is_none_or(|last| last >= USER_SPACE_LIMIT) {
        return Err(InvocationError::InvalidPointer);
    }
    if addr % 4 != 0 {
        return Err(InvocationError::InvalidArgument);
    }
    Ok(())
}
