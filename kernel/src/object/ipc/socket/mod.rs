use alloc::boxed::Box;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::cmp::min;
use core::future::Future;
use core::pin::Pin;
use core::sync::atomic::{AtomicBool, Ordering};
use core::task::{
    Context,
    Poll,
    Waker,
};

use async_trait::async_trait;
use vespertine_abi::op::{
    FileOp,
    SocketOp,
};
use vespertine_abi::{
    AccessRights,
    HandleID,
    Invocation,
    Signal,
    WaitOp,
};

use crate::executor::waiter::{
    AsyncWaiter,
    WaiterList,
    wake_all,
};
use crate::object::help::RightsWrapper;
use crate::object::invoke::{
    InvocationError,
    InvokeContext,
};
use crate::object::ipc::pipeline::PacketPipeEnd;
use crate::object::obj::{
    KernelObject,
    ObjectWaitFuture,
};
use crate::process::current_process;
use crate::sync::Mutex;

#[cfg(feature = "diagnostics")]
mod tests;

const BUFFER_SIZE: usize = 4096;

#[derive(Debug)]
pub struct RingBuffer {
    data: [u8; BUFFER_SIZE],
    head: usize,
    tail: usize,
}

impl RingBuffer {
    pub const fn new() -> Self { Self { data: [0; BUFFER_SIZE], head: 0, tail: 0 } }

    pub fn is_empty(&self) -> bool { self.head == self.tail }

    pub fn is_full(&self) -> bool { ((self.head + 1) % BUFFER_SIZE) == self.tail }

    pub fn len(&self) -> usize { if self.head >= self.tail { self.head - self.tail } else { BUFFER_SIZE - (self.tail - self.head) } }

    pub fn available_space(&self) -> usize { if self.is_full() { 0 } else { BUFFER_SIZE - self.len() - 1 } }

    pub fn push_slice(&mut self, src: &[u8]) -> usize {
        let n = min(src.len(), self.available_space());
        for i in 0..n {
            self.data[self.head] = src[i];
            self.head = (self.head + 1) % BUFFER_SIZE;
        }
        n
    }

    pub fn pop_slice(&mut self, dst: &mut [u8]) -> usize {
        let n = min(dst.len(), self.len());
        for i in 0..n {
            dst[i] = self.data[self.tail];
            self.tail = (self.tail + 1) % BUFFER_SIZE;
        }
        n
    }
}

#[derive(Debug)]
pub struct SocketBusInner {
    pub buffer: RingBuffer,
    pub read_waiters: WaiterList,
    pub write_waiters: WaiterList,
    pub readable_signal_waiters: WaiterList,
    pub writable_signal_waiters: WaiterList,
    pub reader_closed: bool,
}

#[derive(Debug)]
pub struct SocketBus {
    pub inner: Mutex<SocketBusInner>,
    pub is_closed: AtomicBool,
}

impl SocketBus {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(SocketBusInner {
                buffer: RingBuffer::new(),
                read_waiters: WaiterList::new(),
                write_waiters: WaiterList::new(),
                readable_signal_waiters: WaiterList::new(),
                writable_signal_waiters: WaiterList::new(),
                reader_closed: false,
            }),
            is_closed: AtomicBool::new(false),
        }
    }

    pub fn notify_readable(&self) {
        let wakers = {
            let mut inner = self.inner.lock();
            let mut wakers = inner.read_waiters.take_wakers();
            wakers.extend(inner.readable_signal_waiters.take_wakers());
            wakers
        };
        wake_all(wakers);
    }

    pub fn notify_writable(&self) {
        let wakers = {
            let mut inner = self.inner.lock();
            let mut wakers = inner.write_waiters.take_wakers();
            wakers.extend(inner.writable_signal_waiters.take_wakers());
            wakers
        };
        wake_all(wakers);
    }
}

struct SocketReadFuture<'a> {
    endpoint: &'a SocketEndpoint,
    ctx: InvokeContext<'a>,
    buffer_ptr: usize,
    len: usize,
    force_nonblocking: bool,
    waiter: Arc<AsyncWaiter>,
}

impl<'a> SocketReadFuture<'a> {
    fn new(endpoint: &'a SocketEndpoint, buffer_ptr: usize, len: usize, ctx: InvokeContext<'a>) -> Self {
        Self { endpoint, ctx, buffer_ptr, len, force_nonblocking: false, waiter: AsyncWaiter::new() }
    }

    fn nonblocking(mut self) -> Self {
        self.force_nonblocking = true;
        self
    }
}

impl Drop for SocketReadFuture<'_> {
    fn drop(&mut self) { self.waiter.deactivate(); }
}

impl Future for SocketReadFuture<'_> {
    type Output = Result<usize, InvocationError>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let this = self.get_mut();
        let bus = &this.endpoint.read_bus;
        let mut inner = bus.inner.lock();

        let available = inner.buffer.len();
        if available == 0 {
            if bus.is_closed.load(Ordering::Acquire) {
                return Poll::Ready(Ok(0));
            }

            if this.force_nonblocking {
                return Poll::Ready(Err(InvocationError::WouldBlock));
            }

            inner.read_waiters.register(&this.waiter, cx.waker());
            return Poll::Pending;
        }

        let count = min(this.len, available);
        let mut bytes = Vec::new();
        if bytes.try_reserve_exact(count).is_err() {
            return Poll::Ready(Err(InvocationError::OutOfMemory));
        }
        bytes.resize(count, 0);

        if let Err(error) = this.ctx.validate_buffer(this.buffer_ptr, count) {
            return Poll::Ready(Err(error));
        }

        inner.buffer.pop_slice(&mut bytes);
        drop(inner);

        let result = unsafe { this.ctx.write_buffer(this.buffer_ptr, &bytes) };
        bus.notify_writable();
        Poll::Ready(result.map(|()| count))
    }
}

impl<'a> SocketWriteFuture<'a> {
    fn new(endpoint: &'a SocketEndpoint, buffer_ptr: usize, len: usize, ctx: InvokeContext<'a>) -> Self {
        Self { endpoint, ctx, buffer_ptr, len, waiter: AsyncWaiter::new() }
    }

    fn wait_for_space(&self, inner: &mut SocketBusInner, cx: &Context<'_>) -> Poll<Result<usize, InvocationError>> {
        inner.write_waiters.register(&self.waiter, cx.waker());
        Poll::Pending
    }
}

impl Drop for SocketWriteFuture<'_> {
    fn drop(&mut self) { self.waiter.deactivate(); }
}

impl Future for SocketWriteFuture<'_> {
    type Output = Result<usize, InvocationError>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let this = self.get_mut();

        let bus = &this.endpoint.write_bus;
        let mut inner = bus.inner.lock();
        if inner.reader_closed || bus.is_closed.load(Ordering::Acquire) {
            return Poll::Ready(Err(InvocationError::UnsupportedOperation));
        }

        let count = min(this.len, inner.buffer.available_space());
        if count == 0 {
            return this.wait_for_space(&mut inner, cx);
        }
        drop(inner);

        let mut temp = Vec::new();
        if temp.try_reserve_exact(count).is_err() {
            return Poll::Ready(Err(InvocationError::OutOfMemory));
        }
        temp.resize(count, 0);

        if let Err(error) = unsafe { this.ctx.read_buffer(this.buffer_ptr, &mut temp) } {
            return Poll::Ready(Err(error));
        }

        // A user copy may fault and other writers may use the space meanwhile.
        let mut inner = bus.inner.lock();
        if bus.is_closed.load(Ordering::Acquire) {
            return Poll::Ready(Err(InvocationError::UnsupportedOperation));
        }
        let written = inner.buffer.push_slice(&temp);
        if written == 0 {
            return this.wait_for_space(&mut inner, cx);
        }
        drop(inner);

        this.endpoint.write_bus.notify_readable();

        Poll::Ready(Ok(written))
    }
}

struct SocketWriteFuture<'a> {
    endpoint: &'a SocketEndpoint,
    ctx: InvokeContext<'a>,
    buffer_ptr: usize,
    len: usize,
    waiter: Arc<AsyncWaiter>,
}

#[derive(Debug)]
pub struct SocketEndpoint {
    pub read_bus: Arc<SocketBus>,
    pub write_bus: Arc<SocketBus>,
}

#[async_trait]
impl KernelObject for SocketEndpoint {
    fn type_name(&self) -> &'static str { "Socket" }

    async fn invoke(&self, invocation: Invocation, calling_rights: AccessRights, ctx: InvokeContext<'_>) -> Result<usize, InvocationError> {
        match invocation {
            Invocation::File(FileOp::Read { buffer_ptr, len, .. }) => {
                calling_rights.err_if_no(AccessRights::READ)?;
                if len == 0 {
                    return Ok(0);
                }
                ctx.wait(SocketReadFuture::new(self, buffer_ptr, len, ctx)).await
            },
            Invocation::File(FileOp::Write { buffer_ptr, len, .. }) => {
                calling_rights.err_if_no(AccessRights::WRITE)?;
                if len == 0 {
                    return Ok(0);
                }
                ctx.wait(SocketWriteFuture::new(self, buffer_ptr, len, ctx)).await
            },
            Invocation::Socket(SocketOp::TryRead { buffer_ptr, len }) => {
                calling_rights.err_if_no(AccessRights::READ)?;
                if len == 0 {
                    return Ok(0);
                }
                ctx.wait(SocketReadFuture::new(self, buffer_ptr, len, ctx).nonblocking()).await
            },
            Invocation::Wait(WaitOp::One(signal)) => ctx.wait(ObjectWaitFuture::new(self, signal)).await,
            _ => Err(InvocationError::UnsupportedOperation),
        }
    }

    fn current_signals(&self) -> Signal { SocketEndpoint::current_signals(self) }

    fn register_waiter(&self, requested: Signal, waiter: &Arc<AsyncWaiter>, waker: &Waker) -> Result<(), InvocationError> {
        let supported = Signal::READABLE | Signal::WRITABLE | Signal::PEER_CLOSED;
        if requested != (requested & supported) {
            return Err(InvocationError::UnsupportedOperation);
        }

        if requested.contains(Signal::READABLE) || requested.contains(Signal::PEER_CLOSED) {
            self.read_bus.inner.lock().readable_signal_waiters.register(waiter, waker);
        }

        if requested.contains(Signal::WRITABLE) {
            self.write_bus.inner.lock().writable_signal_waiters.register(waiter, waker);
        }

        Ok(())
    }
}

impl Drop for SocketEndpoint {
    fn drop(&mut self) {
        {
            let mut inner = self.read_bus.inner.lock();
            inner.reader_closed = true;
        }
        self.read_bus.notify_writable();

        self.write_bus.is_closed.store(true, Ordering::Release);
        self.write_bus.notify_readable();
    }
}

impl SocketEndpoint {
    pub fn new_pair() -> (Arc<SocketEndpoint>, Arc<SocketEndpoint>) {
        let bus1 = Arc::new(SocketBus::new());
        let bus2 = Arc::new(SocketBus::new());

        let ep1 = Arc::new(SocketEndpoint { read_bus: bus1.clone(), write_bus: bus2.clone() });

        let ep2 = Arc::new(SocketEndpoint { read_bus: bus2, write_bus: bus1 });

        (ep1, ep2)
    }

    pub(crate) fn current_signals(&self) -> Signal {
        let mut signals = Signal(0);
        {
            let inner = self.read_bus.inner.lock();
            if !inner.buffer.is_empty() || self.read_bus.is_closed.load(Ordering::Acquire) {
                signals = signals | Signal::READABLE;
            }
        }
        {
            let inner = self.write_bus.inner.lock();
            if !inner.buffer.is_full() && !inner.reader_closed && !self.write_bus.is_closed.load(Ordering::Acquire) {
                signals = signals | Signal::WRITABLE;
            }
        }
        if self.read_bus.is_closed.load(Ordering::Acquire) {
            signals = signals | Signal::PEER_CLOSED;
        }
        signals
    }

    pub(crate) async fn read_internal(&self, dst: &mut [u8]) -> Result<usize, InvocationError> {
        if dst.is_empty() {
            return Ok(0);
        };
        loop {
            {
                let mut inner = self.read_bus.inner.lock();
                let count = inner.buffer.pop_slice(dst);

                if count != 0 {
                    drop(inner);
                    self.read_bus.notify_writable();
                    return Ok(count);
                }

                if self.read_bus.is_closed.load(Ordering::Acquire) {
                    return Ok(0);
                }
            }

            ObjectWaitFuture::new(self, Signal::READABLE).await?;
        }
    }

    pub(crate) async fn write_record(&self, data: &[u8], ctx: InvokeContext<'_>) -> Result<(), InvocationError> {
        if data.len() > BUFFER_SIZE - 1 {
            return Err(InvocationError::InvalidArgument);
        };

        let waiter = AsyncWaiter::new();
        let result = ctx
            .wait(core::future::poll_fn(|cx| {
                let mut inner = self.write_bus.inner.lock();

                if inner.reader_closed || self.write_bus.is_closed.load(Ordering::Acquire) {
                    return Poll::Ready(Err(InvocationError::UnsupportedOperation));
                }
                if inner.buffer.available_space() < data.len() {
                    inner.write_waiters.register(&waiter, cx.waker());
                    return Poll::Pending;
                }

                let written = inner.buffer.push_slice(data);
                debug_assert_eq!(written, data.len());
                drop(inner);
                self.write_bus.notify_readable();
                Poll::Ready(Ok(()))
            }))
            .await;

        waiter.deactivate();
        result
    }
}

#[derive(Debug)]
pub struct SocketFactory {}

#[async_trait]
impl KernelObject for SocketFactory {
    fn type_name(&self) -> &'static str { "SocketFactory" }

    async fn invoke(
        &self, invocation: Invocation, calling_rights: AccessRights, _ctx: InvokeContext<'_>,
    ) -> Result<usize, InvocationError> {
        match invocation {
            Invocation::Socket(SocketOp::Create) => {
                calling_rights.err_if_no(AccessRights::CREATE)?;
                let (ep1, ep2) = SocketEndpoint::new_pair();
                let current_proc = current_process().ok_or(InvocationError::OutOfMemory)?;

                let mut handles = current_proc.handles.write();
                let h1 = handles.insert(ep1, AccessRights::all());
                let h2 = handles.insert(ep2, AccessRights::all());

                // Pack both handles into return value: low 32 = h1, high 32 = h2
                Ok((h1.0 & 0xFFFFFFFF) | ((h2.0 & 0xFFFFFFFF) << 32))
            },
            Invocation::Socket(SocketOp::CreatePacketPipe) => {
                calling_rights.err_if_no(AccessRights::CREATE)?;
                let (source, sink) = PacketPipeEnd::new_pair()?;
                let process = current_process()
                    .ok_or(InvocationError::OutOfMemory)?;

                let mut handles = process.handles.write();
                let source = handles.insert(source, AccessRights::READ);
                let sink = handles.insert(sink, AccessRights::READ | AccessRights::WRITE);
                Ok((source.0 & 0xffff_ffff) | ((sink.0 & 0xffff_ffff) << 32))
            },
            _ => Err(InvocationError::UnsupportedOperation),
        }
    }
}

pub fn init_ipc_pipeline() -> (HandleID, HandleID) {
    let (ep1, ep2) = SocketEndpoint::new_pair();
    let current_proc = crate::process::current_process().expect("No current process during IPC init");
    let mut handles = current_proc.handles.write();
    let h1 = handles.insert(ep1, AccessRights::all());
    let h2 = handles.insert(ep2, AccessRights::all());
    (h1, h2)
}

#[cfg(feature = "diagnostics")]
pub(crate) fn run_diagnostic_tests() { tests::run(); }
