use crate::object::HandleAuthority;
use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::fmt;
use core::future::poll_fn;
use core::task::{
    Poll,
    Waker,
};

use async_trait::async_trait;
use vespertine_abi::op::{
    FileOp,
    SocketOp,
};
use vespertine_abi::packet::{
    HEADER_LEN,
    MAX_PIPE_PACKET_CONTENT,
    MAX_PIPE_PACKET_WIRE,
    MIN_PIPE_BYTE_PACKET_WIRE,
    PUBLISH_HAS_DISPLAY,
    PUBLISH_NONBLOCK,
    PacketLayout,
    START_PREFIX_LEN,
    StartPrefix,
    packet_wire_len,
};
use vespertine_abi::{
    AccessRights,
    Invocation,
    Signal,
    WaitOp,
};

use crate::executor::waiter::{
    AsyncWaiter,
    WaiterList,
    wake_all,
};
use crate::memory::pool::PoolReservation;
use crate::object::help::RightsWrapper;
use crate::object::invoke::{
    InvocationError,
    InvokeContext,
};
use crate::object::obj::{
    KernelObject,
    ObjectWaitFuture,
};
use crate::process::current_process;
use crate::sync::Mutex;

struct Queued {
    bytes: Vec<u8>,
    _charge: PoolReservation,
}

const PIPE_SLOTS: usize = 64;
const READ_SLICE: usize = 2048;

struct Queue {
    items: VecDeque<Queued>,
    front_offset: usize,
    used_bytes: usize,
    reserved_slots: usize,
    byte_limit: usize,
    slot_limit: usize,
    reader_closed: bool,
    writer_closed: bool,
    read_in_progress: bool,
    changed: WaiterList,
}

impl Queue {
    fn new(slot_limit: usize, byte_limit: usize) -> Result<Self, InvocationError> {
        let mut items = VecDeque::new();
        items.try_reserve_exact(slot_limit).map_err(|_| InvocationError::OutOfMemory)?;

        Ok(Self {
            items,
            front_offset: 0,
            used_bytes: 0,
            reserved_slots: 0,
            byte_limit,
            slot_limit,
            reader_closed: false,
            writer_closed: false,
            read_in_progress: false,
            changed: WaiterList::new(),
        })
    }

    fn has_room(&self, charge: usize) -> bool {
        self.items.len() + self.reserved_slots < self.slot_limit && charge <= self.byte_limit - self.used_bytes
    }

    fn reserve(&mut self, charge: usize) -> Result<(), InvocationError> {
        if charge > self.byte_limit {
            return Err(InvocationError::InvalidArgument);
        }
        if self.reader_closed {
            return Err(InvocationError::BrokenPipe);
        }
        if !self.has_room(charge) {
            return Err(InvocationError::WouldBlock);
        }

        self.used_bytes += charge;
        self.reserved_slots += 1;
        Ok(())
    }

    fn discard_front(&mut self) {
        let item = self.items.pop_front().expect("committed item");
        self.used_bytes -= item.bytes.capacity();
        drop(item);
        self.front_offset = 0;
    }
}

struct WaitRegistration(Arc<AsyncWaiter>);

impl WaitRegistration {
    fn new() -> Self { Self(AsyncWaiter::new()) }
}

impl Drop for WaitRegistration {
    fn drop(&mut self) { self.0.deactivate(); }
}

struct PacketReservation<'a> {
    queue: &'a Mutex<Queue>,
    charge: usize,
    active: bool,
}

impl<'a> PacketReservation<'a> {
    async fn acquire(queue: &'a Mutex<Queue>, charge: usize, nonblocking: bool, ctx: InvokeContext<'_>) -> Result<Self, InvocationError> {
        let mut waiter = None;
        ctx.wait(poll_fn(|cx| {
            let mut state = queue.lock();
            match state.reserve(charge) {
                Ok(()) => Poll::Ready(Ok(Self { queue, charge, active: true })),
                Err(InvocationError::WouldBlock) if !nonblocking => {
                    let waiter = waiter.get_or_insert_with(WaitRegistration::new);
                    state.changed.register(&waiter.0, cx.waker());
                    Poll::Pending
                },
                Err(error) => Poll::Ready(Err(error)),
            }
        }))
        .await
    }

    fn commit(mut self, bytes: Vec<u8>, charge: PoolReservation, ctx: InvokeContext<'_>) -> Result<(), InvocationError> {
        debug_assert_eq!(bytes.len(), self.charge);
        debug_assert_eq!(bytes.capacity(), self.charge);

        let mut state = self.queue.lock();
        let result = if state.reader_closed { Err(InvocationError::BrokenPipe) } else { ctx.check_termination() };
        if let Err(error) = result {
            drop(state);
            drop(bytes);
            drop(charge);
            return Err(error);
        }

        state.items.push_back(Queued { bytes, _charge: charge });
        state.reserved_slots -= 1;
        self.active = false;
        let waiters = state.changed.take_wakers();
        drop(state);
        wake_all(waiters);
        Ok(())
    }
}

impl Drop for PacketReservation<'_> {
    fn drop(&mut self) {
        if self.active {
            let mut state = self.queue.lock();
            state.reserved_slots -= 1;
            state.used_bytes -= self.charge;
            let waiters = state.changed.take_wakers();
            drop(state);
            wake_all(waiters);
        }
    }
}

fn copy_part(ctx: InvokeContext<'_>, base: usize, offset: &mut usize, dst: &mut [u8]) -> Result<(), InvocationError> {
    if dst.is_empty() {
        return Ok(());
    }

    let addr = base.checked_add(*offset).ok_or(InvocationError::InvalidPointer)?;
    unsafe { ctx.read_buffer(addr, dst)? };
    *offset += dst.len();
    Ok(())
}

#[cfg(feature = "diagnostics")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PublishPause {
    BeforeCommit,
    AfterCommit,
}

async fn publish(
    queue: &Mutex<Queue>, ctx: InvokeContext<'_>, kind: u16, flags: u16, display_ptr: usize, display_len: usize, payload_ptr: usize,
    payload_len: usize, #[cfg(feature = "diagnostics")] pause: Option<PublishPause>,
) -> Result<usize, InvocationError> {
    let has_display = flags & PUBLISH_HAS_DISPLAY != 0;
    if flags & !(PUBLISH_HAS_DISPLAY | PUBLISH_NONBLOCK) != 0 || (!has_display && (display_ptr != 0 || display_len != 0)) {
        return Err(InvocationError::InvalidArgument);
    }

    let content_len =
        display_len.checked_add(payload_len).filter(|&len| len <= MAX_PIPE_PACKET_CONTENT).ok_or(InvocationError::InvalidArgument)?;
    let wire_len = packet_wire_len(content_len).ok_or(InvocationError::InvalidArgument)?;

    if display_len != 0 {
        ctx.validate_buffer(display_ptr, display_len)?;
    }
    if payload_len != 0 {
        ctx.validate_buffer(payload_ptr, payload_len)?;
    }

    let nonblocking = flags & PUBLISH_NONBLOCK != 0;
    let reservation = PacketReservation::acquire(queue, wire_len, nonblocking, ctx).await?;
    // charge only once a slot is held, so a blocked writer holds no charge while it waits
    let charge = current_process().ok_or(InvocationError::InvalidHandle)?.default_pool.state().reserve(wire_len)?;

    // on error, drop the private buffer before refunding the reservation
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(wire_len).map_err(|_| InvocationError::OutOfMemory)?;
    if bytes.capacity() != wire_len {
        return Err(InvocationError::OutOfMemory);
    }
    bytes.resize(wire_len, 0);

    let prefix = StartPrefix { payload_len: payload_len as u64, display_len: has_display.then_some(display_len as u64) }.encode();

    let mut remaining = bytes.as_mut_slice();
    let mut display_offset = 0;
    let mut payload_offset = 0;

    for frame in PacketLayout::new(kind, display_len, payload_len) {
        ctx.check_termination()?;

        let (header, rest) = remaining.split_at_mut(HEADER_LEN);
        header.copy_from_slice(&frame.header.encode());
        remaining = rest;

        if frame.start {
            let (dst, rest) = remaining.split_at_mut(START_PREFIX_LEN);
            dst.copy_from_slice(&prefix);
            remaining = rest;
        }

        let (display, rest) = remaining.split_at_mut(frame.display_len);
        copy_part(ctx, display_ptr, &mut display_offset, display)?;

        let (payload, rest) = rest.split_at_mut(frame.payload_len);
        copy_part(ctx, payload_ptr, &mut payload_offset, payload)?;
        remaining = rest;
    }

    debug_assert!(remaining.is_empty());
    #[cfg(feature = "diagnostics")]
    if pause == Some(PublishPause::BeforeCommit) {
        ctx.wait(core::future::pending::<Result<(), InvocationError>>()).await?;
    }

    reservation.commit(bytes, charge, ctx)?;

    #[cfg(feature = "diagnostics")]
    if pause == Some(PublishPause::AfterCommit) {
        ctx.wait(core::future::pending::<Result<(), InvocationError>>()).await?;
    }

    Ok(0)
}

struct ReadClaim<'a>(&'a Mutex<Queue>);

impl Drop for ReadClaim<'_> {
    fn drop(&mut self) {
        let mut state = self.0.lock();
        state.read_in_progress = false;
        let waiters = state.changed.take_wakers();
        drop(state);
        wake_all(waiters);
    }
}

async fn read(queue: &Mutex<Queue>, ctx: InvokeContext<'_>, dst: usize, len: usize, nonblocking: bool) -> Result<usize, InvocationError> {
    if len == 0 {
        return Ok(0);
    }

    let mut waiter = None;
    let claim = ctx
        .wait(poll_fn(|cx| {
            let mut state = queue.lock();
            if !state.read_in_progress && !state.items.is_empty() {
                state.read_in_progress = true;
                return Poll::Ready(Ok(Some(ReadClaim(queue))));
            }
            if state.items.is_empty() && state.writer_closed {
                return Poll::Ready(Ok(None));
            }
            if nonblocking {
                return Poll::Ready(Err(InvocationError::WouldBlock));
            }

            let waiter = waiter.get_or_insert_with(WaitRegistration::new);
            state.changed.register(&waiter.0, cx.waker());
            Poll::Pending
        }))
        .await?;
    drop(waiter);

    let Some(claim) = claim else { return Ok(0) };
    let mut scratch = [0u8; READ_SLICE];
    let count = {
        let state = queue.lock();
        let head = state.items.front().expect("claimed committed item");
        let remaining = &head.bytes[state.front_offset..];
        let count = remaining.len().min(len).min(scratch.len());
        scratch[..count].copy_from_slice(&remaining[..count]);
        count
    };

    // Keep the claim across the user copy. Advance only after it succeeds.
    unsafe { ctx.write_buffer(dst, &scratch[..count])? };

    {
        let mut state = queue.lock();
        state.front_offset += count;
        let head_len = state.items.front().expect("claimed committed item").bytes.len();
        if state.front_offset == head_len {
            state.discard_front();
        }
    }

    drop(claim);
    Ok(count)
}

#[derive(Clone, Copy, Debug)]
enum Side {
    Source,
    Sink,
}

pub(crate) struct PacketPipeEnd {
    queue: Arc<Mutex<Queue>>,
    side: Side,
}

impl fmt::Debug for PacketPipeEnd {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { f.debug_struct("PacketPipeEnd").field("side", &self.side).finish() }
}

impl PacketPipeEnd {
    pub(crate) fn new_pair() -> Result<(Arc<Self>, Arc<Self>), InvocationError> {
        let queue = Arc::new(Mutex::new(Queue::new(PIPE_SLOTS, MAX_PIPE_PACKET_WIRE)?));
        Ok((Arc::new(Self { queue: queue.clone(), side: Side::Source }), Arc::new(Self { queue, side: Side::Sink })))
    }
}

#[async_trait]
impl KernelObject for PacketPipeEnd {
    fn type_name(&self) -> &'static str { "PacketPipe" }

    async fn invoke(&self, invocation: Invocation, authority: HandleAuthority, ctx: InvokeContext<'_>) -> Result<usize, InvocationError> {
        let rights = authority.rights;
        match (self.side, invocation) {
            (Side::Source, Invocation::File(FileOp::Read { buffer_ptr, len, .. })) => {
                rights.err_if_no(AccessRights::READ)?;
                read(&self.queue, ctx, buffer_ptr, len, false).await
            },
            (Side::Source, Invocation::Socket(SocketOp::TryRead { buffer_ptr, len })) => {
                rights.err_if_no(AccessRights::READ)?;
                read(&self.queue, ctx, buffer_ptr, len, true).await
            },
            (
                Side::Sink,
                Invocation::Socket(SocketOp::PublishPacket { kind, flags, display_ptr, display_len, payload_ptr, payload_len }),
            ) => {
                rights.err_if_no(AccessRights::WRITE)?;
                publish(
                    &self.queue,
                    ctx,
                    kind,
                    flags,
                    display_ptr,
                    display_len,
                    payload_ptr,
                    payload_len,
                    #[cfg(feature = "diagnostics")]
                    None,
                )
                .await
            },
            (_, Invocation::Wait(WaitOp::One(signal))) => {
                rights.err_if_no(AccessRights::READ)?;
                ctx.wait(ObjectWaitFuture::new(self, signal)).await
            },
            _ => Err(InvocationError::UnsupportedOperation),
        }
    }

    fn current_signals(&self) -> Signal {
        let state = self.queue.lock();
        let mut signals = Signal(0);

        match self.side {
            Side::Source => {
                let readable = if state.items.is_empty() { state.writer_closed } else { !state.read_in_progress };
                if readable {
                    signals = signals | Signal::READABLE;
                }
                if state.writer_closed {
                    signals = signals | Signal::PEER_CLOSED;
                }
            },
            Side::Sink => {
                if state.reader_closed {
                    signals = signals | Signal::PEER_CLOSED;
                } else if state.has_room(MIN_PIPE_BYTE_PACKET_WIRE) {
                    signals = signals | Signal::WRITABLE;
                }
            },
        }

        signals
    }

    fn register_waiter(&self, requested: Signal, waiter: &Arc<AsyncWaiter>, waker: &Waker) -> Result<(), InvocationError> {
        let supported = match self.side {
            Side::Source => Signal::READABLE | Signal::PEER_CLOSED,
            Side::Sink => Signal::WRITABLE | Signal::PEER_CLOSED,
        };
        if requested != (requested & supported) {
            return Err(InvocationError::UnsupportedOperation);
        }

        self.queue.lock().changed.register(waiter, waker);
        Ok(())
    }
}

impl Drop for PacketPipeEnd {
    fn drop(&mut self) {
        let mut state = self.queue.lock();

        match self.side {
            Side::Source => {
                state.reader_closed = true;
                while !state.items.is_empty() {
                    state.discard_front();
                }
            },
            Side::Sink => {
                state.writer_closed = true;
            },
        }

        let waiters = state.changed.take_wakers();
        drop(state);
        wake_all(waiters);
    }
}
