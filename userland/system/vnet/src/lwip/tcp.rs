use std::collections::VecDeque;
use std::rc::Rc;
use std::cell::RefCell;
use std::ffi::c_void;
use std::future::poll_fn;
use std::net::Ipv4Addr;
use std::net::SocketAddr;
use std::ptr::{
    self,
    NonNull,
};
use std::task::{
    Context,
    Poll,
    Waker,
};

use super::{
    ERR_MEM,
    LwIPResult,
    OK,
    Pbuf,
    TransportError,
    raw,
    ip_address,
};
use crate::interface::from_ipv4;
use crate::stack::Stack;

#[derive(Clone, Copy)]
enum Pcb {
    Owned(NonNull<raw::tcp_pcb>),
    Released,
    Failed(TransportError),
}

#[derive(Clone, Copy)]
pub struct Options {
    pub no_delay: bool,
    pub keep_alive: bool,
    pub ttl: u8,
}

/// what lwIP's callbacks reach through the pcb's argument
/// never borrowed across a tcp_ call, since lwIP may call back from inside it
struct State {
    /// the live pcb, or why lwIP freed it
    pcb: Pcb,
    failure_waiter: Option<Waker>,
    connected: bool,
    /// the peer has sent everything it will
    finished: bool,
    received: VecDeque<Pbuf>,
    /// bytes already read from the first received pbuf
    offset: usize,
    /// waits for the connection or for data
    reader: Option<Waker>,
    /// waits for send buffer space
    writer: Option<Waker>,
    send_finished: bool,
}

impl State {
    fn poll_connected(&mut self, cx: &mut Context<'_>) -> Poll<LwIPResult<()>> {
        self.live_pcb()?;
        if self.connected {
            return Poll::Ready(Ok(()));
        }
        self.reader = Some(cx.waker().clone());
        Poll::Pending
    }

    fn poll_read(&mut self, cx: &mut Context<'_>, buf: &mut [u8]) -> Poll<LwIPResult<usize>> {
        let mut copied = 0;
        while copied < buf.len() {
            let Some(pbuf) = self.received.front() else { break };
            let count = pbuf.copy_to(self.offset, &mut buf[copied..]);
            copied += count;
            self.offset += count;
            if self.offset == pbuf.len() {
                self.received.pop_front();
                self.offset = 0;
            }
        }

        if copied > 0 || self.finished {
            return Poll::Ready(Ok(copied));
        }
        self.live_pcb()?;
        self.reader = Some(cx.waker().clone());
        Poll::Pending
    }

    fn failure(&self, code: raw::err_t) -> TransportError {
        match i32::from(code) {
            raw::ERR_RST if self.connected => TransportError::Reset,
            raw::ERR_RST => TransportError::Refused,
            raw::ERR_ABRT => TransportError::TimedOut,
            raw::ERR_MEM => TransportError::Exhausted,
            raw::ERR_RTE => TransportError::Unreachable,
            _ => TransportError::Internal,
        }
    }

    fn live_pcb(&self) -> Result<NonNull<raw::tcp_pcb>, TransportError> {
        match self.pcb {
            Pcb::Owned(ptr) => Ok(ptr),
            Pcb::Failed(error) => Err(error),
            Pcb::Released => Err(TransportError::Internal),
        }
    }

    fn release_finished(&mut self) {
        if self.finished &&
            self.send_finished &&
            let Pcb::Owned(pcb) = self.pcb
        {
            unsafe { detach(pcb) };
            self.pcb = Pcb::Released;
        }
    }
}

unsafe fn detach(pcb: NonNull<raw::tcp_pcb>) {
    let pcb = pcb.as_ptr();
    unsafe {
        raw::tcp_arg(pcb, ptr::null_mut());
        raw::tcp_recv(pcb, None);
        raw::tcp_sent(pcb, None);
        raw::tcp_err(pcb, None);
    }
}

/// applies 'change' to the state behind a callback's argument, then wakes the task it returns
unsafe fn update(arg: *mut c_void, change: impl FnOnce(&mut State) -> Option<Waker>) {
    // SAFETY: connection owns the state, and unregisters it from the pcb before dropping it
    let state = unsafe { &*arg.cast::<RefCell<State>>() };
    let waker = change(&mut state.borrow_mut());
    if let Some(waker) = waker {
        waker.wake();
    }
}

unsafe extern "C" fn on_connected(arg: *mut c_void, _pcb: *mut raw::tcp_pcb, _status: raw::err_t) -> raw::err_t {
    unsafe {
        update(arg, |state| {
            state.connected = true;
            state.reader.take()
        })
    };
    OK
}

/// takes ownership of 'pbuf', null means the peer has finished sending
unsafe extern "C" fn on_received(arg: *mut c_void, _pcb: *mut raw::tcp_pcb, pbuf: *mut raw::pbuf, _status: raw::err_t) -> raw::err_t {
    unsafe {
        update(arg, |state| {
            match NonNull::new(pbuf) {
                Some(pbuf) => state.received.push_back(Pbuf::from_raw(pbuf)),
                None => {
                    state.finished = true;
                    state.release_finished();
                },
            }
            state.reader.take()
        })
    };
    OK
}

unsafe extern "C" fn on_sent(arg: *mut c_void, _pcb: *mut raw::tcp_pcb, _len: u16) -> raw::err_t {
    unsafe { update(arg, |state| state.writer.take()) };
    OK
}

/// lwIP has already freed the pcb
unsafe extern "C" fn on_error(arg: *mut c_void, code: raw::err_t) {
    unsafe {
        update(arg, |state| {
            state.pcb = Pcb::Failed(state.failure(code));
            state.reader.take()
        });
        update(arg, |state| state.writer.take());
        update(arg, |state| state.failure_waiter.take());
    }
}

/// dropping closes the connection
pub struct TcpConnection {
    state: Rc<RefCell<State>>,
    stack: Stack,
}

impl TcpConnection {
    pub async fn connect(address: Ipv4Addr, port: u16, stack: &Stack) -> LwIPResult<Self> {
        let pcb = NonNull::new(unsafe { raw::tcp_new_ip_type(raw::IPADDR_TYPE_V4 as u8) }).ok_or_else(|| TransportError::Exhausted)?;
        let state = State {
            pcb: Pcb::Owned(pcb),
            failure_waiter: None,
            connected: false,
            finished: false,
            received: VecDeque::new(),
            offset: 0,
            reader: None,
            writer: None,
            send_finished: false,
        };
        // built before connecting, so every early return below closes the pcb
        let connection = Self { state: Rc::new(RefCell::new(state)), stack: stack.clone() };

        let address = from_ipv4(address);
        let status = unsafe {
            let pcb = pcb.as_ptr();
            raw::tcp_arg(pcb, Rc::as_ptr(&connection.state).cast_mut().cast());
            raw::tcp_recv(pcb, Some(on_received));
            raw::tcp_sent(pcb, Some(on_sent));
            raw::tcp_err(pcb, Some(on_error));
            raw::tcp_connect(pcb, &address, port, Some(on_connected))
        };
        if status != OK {
            return Err(connection.state.borrow().failure(status));
        }
        stack.reschedule();

        poll_fn(|cx| connection.state.borrow_mut().poll_connected(cx)).await?;
        Ok(connection)
    }

    /// bytes read, 0 once the peer has finished sending
    /// they count against the receive window until reopen_window
    async fn read(&self, buf: &mut [u8]) -> LwIPResult<usize> { poll_fn(|cx| self.state.borrow_mut().poll_read(cx, buf)).await }

    /// the most the peer may have in flight. only settled once connected
    fn max_window(&self) -> usize {
        let pcb = self.state.borrow().pcb;
        let scaled = matches!(pcb, Pcb::Owned(pcb) if u32::from(unsafe { pcb.as_ref() }.flags) & raw::TF_WND_SCALE != 0);
        if scaled { raw::TCP_WND as usize } else { usize::from(u16::MAX) }
    }

    /// lets the peer send 'count' more bytes
    fn reopen_window(&self, mut count: usize) {
        let pcb = self.state.borrow().pcb;
        let Pcb::Owned(pcb) = pcb else { return };
        while count > 0 {
            let len = count.min(usize::from(u16::MAX));
            unsafe { raw::tcp_recved(pcb.as_ptr(), len as u16) };
            count -= len;
        }
        self.stack.reschedule();
    }

    // a reset can arrive after eof, when neither half has an outstanding tcp operation
    pub async fn failure(&self) -> TransportError {
        poll_fn(|cx| {
            let mut state = self.state.borrow_mut();
            if let Pcb::Failed(error) = state.pcb {
                return Poll::Ready(error);
            }
            state.failure_waiter = Some(cx.waker().clone());
            Poll::Pending
        })
        .await
    }

    pub fn window(&self, capacity: usize) -> LwIPResult<ReceiveWindow<'_>> {
        let spare = capacity.checked_sub(self.max_window()).ok_or(TransportError::Internal)?;
        Ok(ReceiveWindow { tcp: self, spare, held: 0 })
    }

    pub async fn write_all(&self, mut buf: &[u8]) -> LwIPResult<()> {
        let mut retries = 0;
        while !buf.is_empty() {
            match poll_fn(|cx| self.poll_write(cx, buf)).await {
                Ok(written) => {
                    buf = &buf[written..];
                    retries = 0;
                },
                // No local ACK can free a shared allocation. Retry for at most ~2s without spinning.
                Err(TransportError::Exhausted) if retries < 40 => {
                    retries += 1;
                    self.stack.handle.sleep(50_000_000).await.map_err(|_| TransportError::Internal)?;
                },
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }

    /// queues as much of 'buf' as fits, at least one byte
    fn poll_write(&self, cx: &mut Context<'_>, buf: &[u8]) -> Poll<LwIPResult<usize>> {
        let pcb = self.state.borrow().live_pcb()?.as_ptr();

        let space = unsafe { (*pcb).snd_buf } as usize;
        let len = buf.len().min(space).min(usize::from(u16::MAX));
        if len > 0 {
            let status = unsafe { raw::tcp_write(pcb, buf.as_ptr().cast(), len as u16, raw::TCP_WRITE_FLAG_COPY as u8) };
            if status == OK {
                // the data is queued either way, lwIP's timer retries a failed output
                unsafe { raw::tcp_output(pcb) };
                self.stack.reschedule();
                return Poll::Ready(Ok(len));
            }
            // with nothing in flight, no acknowledgement will come to wake the writer
            if status != ERR_MEM || unsafe { (*pcb).snd_queuelen } == 0 {
                return Poll::Ready(Err(self.state.borrow().failure(status)));
            }
        }
        self.state.borrow_mut().writer = Some(cx.waker().clone());
        Poll::Pending
    }

    pub fn finish(&self) -> Result<(), TransportError> {
        let pcb = self.state.borrow().live_pcb()?;
        let status = unsafe { raw::tcp_shutdown(pcb.as_ptr(), 0, 1) };
        let mut state = self.state.borrow_mut();
        if status != OK {
            return Err(state.failure(status));
        }
        state.send_finished = true;
        state.release_finished();
        self.stack.reschedule();
        Ok(())
    }

    /// (local, remote)
    pub fn addresses(&self) -> LwIPResult<(SocketAddr, SocketAddr)> {
        let pcb = self.state.borrow().live_pcb()?;
        let pcb = unsafe { pcb.as_ref() };
        let address = |ip: &raw::ip_addr_t| ip_address(ip).ok_or(TransportError::Internal);
        Ok((SocketAddr::new(address(&pcb.local_ip)?, pcb.local_port), SocketAddr::new(address(&pcb.remote_ip)?, pcb.remote_port)))
    }

    pub fn configure(&self, options: Options) {
        let pcb = self.state.borrow().pcb;
        let Pcb::Owned(mut pcb) = pcb else { return };
        let set = |bits: u32, bit: u32, enabled: bool| if enabled { bits | bit } else { bits & !bit };
        let flush = {
            let pcb = unsafe { pcb.as_mut() };
            let delayed = u32::from(pcb.flags) & raw::TF_NODELAY == 0;
            pcb.flags = set(pcb.flags.into(), raw::TF_NODELAY, options.no_delay) as _;
            pcb.so_options = set(pcb.so_options.into(), raw::SOF_KEEPALIVE, options.keep_alive) as _;
            pcb.ttl = options.ttl;
            delayed && options.no_delay
        };
        if flush {
            // send what was being held back. lwIP's timer retries a failed output
            unsafe { raw::tcp_output(pcb.as_ptr()) };
            self.stack.reschedule();
        }
    }
}

/// dropping closes the connection, or resets it if finish was never called
impl Drop for TcpConnection {
    fn drop(&mut self) {
        let (pcb, send_finished) = {
            let state = self.state.borrow();
            (state.pcb, state.send_finished)
        };
        let Pcb::Owned(pcb) = pcb else { return };
        unsafe {
            detach(pcb);
            // an unfinished stream must not look complete to the peer
            if !send_finished || raw::tcp_close(pcb.as_ptr()) != OK {
                raw::tcp_abort(pcb.as_ptr());
            }
        }
        self.stack.reschedule();
    }
}

// the ring must hold the entire negotiated window
pub struct ReceiveWindow<'a> {
    tcp: &'a TcpConnection,
    spare: usize,
    held: usize,
}
impl ReceiveWindow<'_> {
    pub fn consumed(&mut self, unread: usize) -> Result<(), ()> {
        let hold = unread.saturating_sub(self.spare);
        let reopen = self.held.checked_sub(hold).ok_or(())?;
        if reopen != 0 {
            self.tcp.reopen_window(reopen);
            self.held = hold;
        }
        Ok(())
    }

    pub async fn read(&mut self, buf: &mut [u8]) -> LwIPResult<usize> {
        let count = self.tcp.read(buf).await?;
        self.held += count;
        Ok(count)
    }
}
