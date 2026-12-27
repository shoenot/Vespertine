use std::pin::Pin;
use std::task::{Context, Poll};
use std::io;

use vstd::{ErrorKind, StdResult};


pub trait PollIo {
    fn poll_read(&mut self, cx: &mut Context<'_>, buf: &mut [u8]) -> Poll<io::Result<usize>>;
    fn poll_write(&mut self, cx: &mut Context<'_>, buf: &[u8]) -> Poll<io::Result<usize>>;
    fn poll_flush(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>>;
    fn poll_finish(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>>;
}

pub(crate) type Wait = Pin<Box<dyn Future<Output = StdResult<()>>>>;

pub(crate) fn poll_io(
    waiting: &mut Option<Wait>, 
    cx: &mut Context<'_>, 
    wait: impl Fn() -> Wait, 
    mut attempt: impl FnMut() -> StdResult<usize>
) -> Poll<io::Result<usize>> {
    loop {
        if let Some(future) = waiting {
            let result = ready!(future.as_mut().poll(cx));
            *waiting = None;
            result.map_err(io_error)?;
        }
        match attempt() {
            Err(e) if e.kind == ErrorKind::WouldBlock => *waiting = Some(wait()),
            result => return Poll::Ready(result.map_err(io_error)),
        }
    }
}

pub(crate) fn io_error(error: Error) -> io::Error {
    let kind = match error.kind {
        ErrorKind::ConnectionReset => io::ErrorKind::ConnectionReset,
        ErrorKind::BrokenSocket => io::ErrorKind::BrokenPipe,
        ErrorKind::TimedOut => io::ErrorKind::TimedOut,
        _ => io::ErrorKind::Other,
    };
    io::Error::new(kind, error.to_string())
}
