use core::future::Future;
use core::pin::Pin;
use core::task::{
    Context,
    Poll,
};

use vespertine_abi::{
    HandleID,
    Signal,
};
use vstd::{
    ErrorKind,
    StdResult,
};

use crate::Handle;
use crate::reactor::Key;

/// 'attempt' returns Ok(None) when it would block
/// the future then waits for 'signals' on 'source' and tries again
pub(crate) struct Readiness<'a, F> {
    handle: &'a Handle,
    source: HandleID,
    signals: Signal,
    attempt: F,
    key: Option<Key>,
}

impl<'a, F> Readiness<'a, F> {
    pub(crate) fn new(handle: &'a Handle, source: HandleID, signals: Signal, attempt: F) -> Self {
        Self { handle, source, signals, attempt, key: None }
    }
}

impl Handle {
    pub fn ready(&self, source: HandleID, signals: Signal) -> impl Future<Output = StdResult<()>> + '_ {
        let mut subscribed = false;
        Readiness::new(self, source, signals, move || {
            if subscribed {
                return Ok(Some(()));
            }
            subscribed = true;
            Ok(None)
        })
    }
}

impl<T, F: FnMut() -> StdResult<Option<T>> + Unpin> Future for Readiness<'_, F> {
    type Output = StdResult<T>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let this = self.get_mut();
        let reactor = &this.handle.inner.reactor;

        if let Some(key) = this.key {
            if reactor.rearm(key, cx.waker()) {
                return Poll::Pending;
            }
            this.key = None;
        }

        match (this.attempt)() {
            Ok(Some(value)) => Poll::Ready(Ok(value)),
            Ok(None) => match reactor.register(this.source, this.signals, cx.waker()) {
                Ok(key) => {
                    this.key = Some(key);
                    Poll::Pending
                },
                Err(error) => Poll::Ready(Err(error)),
            },
            Err(error) => Poll::Ready(Err(error)),
        }
    }
}

impl<F> Drop for Readiness<'_, F> {
    fn drop(&mut self) {
        if let Some(key) = self.key.take() {
            self.handle.inner.reactor.cancel(key);
        }
    }
}

pub(crate) fn would_block<T>(result: StdResult<T>) -> StdResult<Option<T>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(error) if error.kind == ErrorKind::WouldBlock => Ok(None),
        Err(error) => Err(error),
    }
}
