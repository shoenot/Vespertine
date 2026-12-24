use core::cell::Cell;
use core::future::poll_fn;
use core::task::{
    Poll,
    Waker,
};

/// coalesces notifications for one waiter. a second waiter would replace the first
#[derive(Default)]
pub struct Notify {
    pending: Cell<bool>,
    waker: Cell<Option<Waker>>,
}

impl Notify {
    pub fn notify(&self) {
        self.pending.set(true);
        if let Some(waker) = self.waker.take() {
            waker.wake();
        }
    }

    pub fn wait(&self) -> impl Future<Output = ()> + '_ {
        poll_fn(|cx| {
            if self.pending.replace(false) {
                return Poll::Ready(());
            };
            self.waker.set(Some(cx.waker().clone()));
            Poll::Pending
        })
    }
}
