use core::{any::Any, future::poll_fn, pin::Pin, sync::atomic::{AtomicBool, Ordering}, task::{Poll, Waker}};
use alloc::boxed::Box;

use alloc::{collections::{btree_map::BTreeMap, vec_deque::VecDeque}, sync::{Arc, Weak}, task::Wake, vec::Vec};
use async_trait::async_trait;
use vespertine_abi::{AccessRights, Invocation, PortEventKind, PortEvent, PortOp, Signal, WaitOp};

use crate::{executor::{async_mutex::AsyncMutex, async_sleep::{AsyncSleep, sleep_until_ticks}, waiter::{AsyncWaiter, WaiterList, wake_all}}, memory::pool::{PoolReservation, PoolState}, object::{HandleAuthority, InvocationResult, KObj, KernelObject, ObjectWaitFuture, help::RightsWrapper, invoke::{InvocationError, InvokeContext}, resolve_waitable}, process::current_process, sync::IrqTicketLock, time::uptime_deadline_ticks};



const MAX_BINDINGS: usize = 4096;
const BINDING_CHARGE: usize = size_of::<Binding>() 
    + size_of::<AsyncWaiter>() 
    + size_of::<Subscription>() 
    + size_of::<Arc<Binding>>() 
    + 64; // + allocator overhead
const EVENT_LEN: usize = size_of::<PortEvent>();

#[derive(Debug)]
struct Binding {
    cookie: u64,
    requested: Signal,
    source: Weak<dyn KernelObject>,
    waiter: Arc<AsyncWaiter>,
    queued: AtomicBool,
    unbound: AtomicBool,
    port: Weak<PortInner>,
}

impl Wake for Binding {
    fn wake(self: Arc<Self>) { self.enqueue() }
    fn wake_by_ref(self: &Arc<Self>) { self.enqueue() }
}

impl Binding {
    fn enqueue(self: &Arc<Self>) {
        if self.unbound.load(Ordering::Acquire) || self.queued.swap(true, Ordering::AcqRel) {
            return;
        }
        let Some(port) = self.port.upgrade() else { return };
        let wakers = {
            let mut st = port.state.lock();
            if self.unbound.load(Ordering::Acquire) {
                return;
            }
            st.ready.push_back(Arc::clone(self));
            st.waiters.take_wakers()
        };
        wake_all(wakers);
    }


    fn arm(self: &Arc<Self>) -> InvocationResult<()> {
        self.queued.store(false, Ordering::Release);
        // check -> register -> recheck
        let Some(source) = self.source.upgrade() else {
            self.enqueue();     // delivered as RETIRED
            return Ok(());
        };
        if source.current_signals() & self.requested != Signal(0) {
            self.enqueue();
            return Ok(());
        }
        source.register_waiter(self.requested, &self.waiter, &Waker::from(Arc::clone(self)))?;
        if source.current_signals() & self.requested != Signal(0) {
            self.enqueue();
        }
        Ok(())
    }

    fn detach(&self) {
        self.unbound.store(true, Ordering::Release);
        self.waiter.deactivate();
    }
}

#[derive(Debug)]
struct PortState {
    live: usize,
    ready: VecDeque<Arc<Binding>>,
    waiters: WaiterList,
}

#[derive(Debug)]
pub(crate) struct Subscription {
    binding: Arc<Binding>,
}

impl Drop for Subscription {
    fn drop(&mut self) {
        self.binding.detach();
        if let Some(port) = self.binding.port.upgrade() {
            let mut st = port.state.lock();
            st.live -= 1;
            st.ready.retain(|queued| !Arc::ptr_eq(queued, &self.binding));
        }
    }
}

#[async_trait]
impl KernelObject for Subscription {
    fn type_name(&self) -> &'static str { "Subscription" }

    async fn invoke(&self, _: Invocation, _: HandleAuthority, _: InvokeContext<'_>) -> InvocationResult<usize> {
        Err(InvocationError::UnsupportedOperation)
    }
}

#[derive(Debug)]
struct PortInner {
    capacity: usize,
    state: IrqTicketLock<PortState>,
    consumer: AsyncMutex<()>,
    _memory: PoolReservation,
}

#[derive(Debug)]
pub(crate) struct Port {
    inner: Arc<PortInner>,
}

enum Outcome {
    Skip,
    Idle,
    Fired,
    Retired,
}

impl Port {
    pub fn new(capacity: usize, pool: &Arc<PoolState>) -> InvocationResult<Self> {
        if capacity == 0 || capacity > MAX_BINDINGS {
            return Err(InvocationError::InvalidArgument);
        }
        let memory = pool.reserve(size_of::<PortInner>() + capacity * BINDING_CHARGE)?;
        let mut ready = VecDeque::new();
        ready.try_reserve_exact(capacity).map_err(|_| InvocationError::OutOfMemory)?;
        let state = PortState { live: 0, ready, waiters: WaiterList::new() };
        Ok(Self {
            inner: Arc::new(PortInner {
                capacity,
                state: IrqTicketLock::new(state),
                consumer: AsyncMutex::new(()),
                _memory: memory,
            }),
        })
    }

    fn subscribe(&self, source: KObj, requested: Signal, cookie: u64) -> InvocationResult<Arc<Subscription>> {
        if requested == Signal(0) || source.as_any().is::<Port>() {
            return Err(InvocationError::InvalidArgument);
        }
        {
            let mut st = self.inner.state.lock();
            if st.live == self.inner.capacity {
                return Err(InvocationError::BufferFull);
            }
            st.live += 1;
        }
        let binding = Arc::new(Binding {
            cookie,
            requested,
            source: Arc::downgrade(&source),
            waiter: AsyncWaiter::new(),
            queued: AtomicBool::new(false),
            unbound: AtomicBool::new(false),
            port: Arc::downgrade(&self.inner),
        });
        let subscription = Arc::new(Subscription { binding: Arc::clone(&binding) });
        binding.arm()?;
        Ok(subscription)
    }

    fn deliver(&self, events_ptr: usize, max: usize, ctx: InvokeContext<'_>) -> InvocationResult<usize> {
        // claim only what is queued right now, so a re-queued Level binding waits for the next call
        let mut claimed = Vec::new();
        claimed.try_reserve_exact(max).map_err(|_| InvocationError::OutOfMemory)?;
        {
            let mut st = self.inner.state.lock();
            let n = st.ready.len().min(max);
            claimed.extend(st.ready.drain(..n));
        }

        let mut events = Vec::new();
        let mut outcomes = Vec::new();
        events.try_reserve_exact(claimed.len() * EVENT_LEN).map_err(|_| InvocationError::OutOfMemory)?;
        outcomes.try_reserve_exact(claimed.len()).map_err(|_| InvocationError::OutOfMemory)?;
        for binding in &claimed {
            let outcome = if binding.unbound.load(Ordering::Acquire) {
                Outcome::Skip
            } else if let Some(source) = binding.source.upgrade() {
                let observed = source.current_signals() & binding.requested;
                if observed == Signal(0) {
                    Outcome::Idle
                } else {
                    push_event(&mut events, binding.cookie, observed, PortEventKind::Signaled);
                    Outcome::Fired
                }
            } else {
                push_event(&mut events, binding.cookie, Signal(0), PortEventKind::Retired);
                Outcome::Retired
            };
            outcomes.push(outcome);
        }

        // a fault puts the whole claim back in order and consumes nothing
        let count = events.len() / EVENT_LEN;
        if count != 0 {
            if let Err(error) = unsafe { ctx.write_buffer(events_ptr, &events) } {
                let mut st = self.inner.state.lock();
                for binding in claimed.into_iter().rev().filter(|b| !b.unbound.load(Ordering::Acquire)) {
                    st.ready.push_front(binding);
                }
                return Err(error);
            }
        }

        // commit
        for (binding, outcome) in claimed.iter().zip(outcomes) {
            match outcome {
                Outcome::Skip => {},
                // the subscription still exists until closed, it just never fires again
                Outcome::Retired => binding.detach(),
                Outcome::Fired | Outcome::Idle => {
                    if binding.arm().is_err() {
                        binding.detach();
                    }
                },
            }
        }
        Ok(count)
    }

    async fn wait(&self, events_ptr: usize, max: usize, deadline_ns: Option<usize>, ctx: InvokeContext<'_>) -> InvocationResult<usize> {
        if max == 0 { return Err(InvocationError::InvalidArgument) };
        let max = max.min(self.inner.capacity);
        ctx.validate_buffer(events_ptr, max * EVENT_LEN)?;
        let mut timeout = deadline_ns.map(|ns| sleep_until_ticks(uptime_deadline_ticks(ns)));

        ctx.wait(async {
            loop {
                {
                    let _consumer = self.inner.consumer.lock().await;
                    let count = self.deliver(events_ptr, max, ctx)?;
                    if count != 0 {
                        return Ok(count);
                    }
                }
                if !self.until_queued(&mut timeout).await {
                    return Ok(0);
                }
            }
        })
        .await
    }

    async fn until_queued(&self, timeout: &mut Option<AsyncSleep>) -> bool {
        let waiter = AsyncWaiter::new();
        let queued = poll_fn(|cx| {
            {
                let mut st = self.inner.state.lock();
                if !st.ready.is_empty() {
                    return Poll::Ready(true);
                }
                st.waiters.register(&waiter, cx.waker());
            }
            if let Some(t) = timeout.as_mut() {
                if Pin::new(t).poll(cx).is_ready() {
                    return Poll::Ready(false);
                }
            }
            Poll::Pending
        })
        .await;
        waiter.deactivate();
        queued
    }
}

fn push_event(out: &mut Vec<u8>, cookie: u64, observed: Signal, kind: PortEventKind) {
    out.extend_from_slice(&cookie.to_le_bytes());
    out.extend_from_slice(&observed.bits().to_le_bytes());
    out.extend_from_slice(&(kind as u32).to_le_bytes());
}

#[async_trait]
impl KernelObject for Port {
    fn type_name(&self) -> &'static str { "Port" }

    fn as_any(&self) -> &dyn Any { self }

    fn current_signals(&self) -> Signal {
        if self.inner.state.lock().ready.is_empty() { Signal(0) } else { Signal::READABLE }
    }

    fn register_waiter(&self, requested: Signal, waiter: &Arc<AsyncWaiter>, waker: &Waker) -> InvocationResult<()> {
        if requested != Signal::READABLE {
            return Err(InvocationError::UnsupportedOperation);
        }
        self.inner.state.lock().waiters.register(waiter, waker);
        Ok(())
    }

    async fn invoke(&self, invocation: Invocation, authority: HandleAuthority, ctx: InvokeContext<'_>) -> InvocationResult<usize> {
        let rights = authority.rights;
        match invocation {
            Invocation::Port(PortOp::Subscribe { source, cookie, signals }) => {
                rights.err_if_no(AccessRights::MUTATE)?;
                let process = current_process().ok_or(InvocationError::InvalidHandle)?;
                let object = resolve_waitable(&process.handles.read(), source, signals)?;
                let subscription = self.subscribe(object, signals, cookie)?;
                Ok(process.handles.write().insert_with_authority(subscription, HandleAuthority::local(AccessRights::new())).0)
            },
            Invocation::Port(PortOp::Wait { events_ptr, max }) => {
                rights.err_if_no(AccessRights::READ)?;
                self.wait(events_ptr, max, None, ctx).await
            },
            Invocation::Port(PortOp::WaitUntil { events_ptr, max, deadline_ns }) => {
                rights.err_if_no(AccessRights::READ)?;
                self.wait(events_ptr, max, Some(deadline_ns), ctx).await
            },
            Invocation::Wait(WaitOp::One(signal)) if signal == Signal::READABLE => {
                rights.err_if_no(AccessRights::READ)?;
                ctx.wait(ObjectWaitFuture::new(self, signal)).await
            },
            _ => Err(InvocationError::UnsupportedOperation),
        }
    }
}
