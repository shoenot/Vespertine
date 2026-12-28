use std::cell::{
    Cell,
    RefCell,
};
use std::future::poll_fn;
use std::task::{
    Poll,
    Waker,
};

pub struct Mailbox<T> {
    value: RefCell<Option<T>>,
    waker: Cell<Option<Waker>>,
}

impl<T> Mailbox<T> {
    pub fn new() -> Self { Self { value: RefCell::new(None), waker: Cell::new(None) } }

    pub fn put(&self, value: T) {
        self.value.replace(Some(value));
        if let Some(waker) = self.waker.take() {
            waker.wake();
        }
    }

    pub fn try_take(&self) -> Option<T> { self.value.take() }

    pub async fn take(&self) -> T {
        poll_fn(|cx| match self.try_take() {
            Some(value) => Poll::Ready(value),
            None => {
                self.waker.set(Some(cx.waker().clone()));
                Poll::Pending
            },
        })
        .await
    }
}
