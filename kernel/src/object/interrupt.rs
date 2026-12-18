use alloc::boxed::Box;
use alloc::sync::Arc;
use core::any::Any;
use core::cell::UnsafeCell;
use core::future::ready;
use core::ptr::null_mut;
use core::sync::atomic::{
    AtomicBool,
    AtomicU64,
    Ordering,
};
use core::task::Waker;

use async_trait::async_trait;
use vespertine_abi::{
    Invocation,
    Signal,
};

use crate::drivers::pci::msi::MsixTable;
use crate::executor::waiter::{
    AsyncWaiter,
    WaiterList,
    wake_all,
};
use crate::interrupts::alloc::{
    Affinity,
    VectorBlock,
    allocate,
    free,
};
use crate::interrupts::deferred::defer;
use crate::interrupts::trap::register;
use crate::object::invoke::{
    InvocationError,
    InvokeContext,
};
use crate::object::{
    HandleAuthority,
    InvocationResult,
    KernelObject,
    ObjectWaitFuture,
    take,
    take_buffer,
};
use crate::sync::IrqTicketLock;

#[derive(Debug)]
enum Source {
    Msix {
        table: Arc<MsixTable>,
        entry: usize,
    },
    #[cfg(feature = "diagnostics")]
    Synthetic,
}

impl Source {
    fn mask(&self) {
        match self {
            Self::Msix { table, entry } => table.mask(*entry),
            #[cfg(feature = "diagnostics")]
            Self::Synthetic => {},
        }
    }
}

#[derive(Debug)]
pub(crate) struct InterruptInner {
    /// deliveries since the last acknowledgement
    pending: AtomicU64,
    /// in this core's deferred ring
    pub(crate) next: UnsafeCell<*mut InterruptInner>,
    queued: AtomicBool,
    source: Source,
    waiters: IrqTicketLock<WaiterList>,
}

unsafe impl Send for InterruptInner {}
unsafe impl Sync for InterruptInner {}

impl InterruptInner {
    pub(crate) fn deliver(&self) {
        self.queued.store(false, Ordering::Release);
        let wakers = self.waiters.lock().take_wakers();
        wake_all(wakers);
    }
}

extern "C" fn interrupt_entry(arg: usize) {
    let inner = unsafe { &*(arg as *const InterruptInner) };
    inner.pending.fetch_add(1, Ordering::AcqRel);
    if inner.queued.swap(true, Ordering::AcqRel) {
        return;
    };
    unsafe { Arc::increment_strong_count(inner) }; // the ring's refcount
    defer(inner);
}

#[derive(Debug)]
pub(crate) struct Interrupt {
    inner: Arc<InterruptInner>,
    vector: Option<VectorBlock>,
}

impl Interrupt {
    fn inner(source: Source) -> Arc<InterruptInner> {
        Arc::new(InterruptInner {
            pending: AtomicU64::new(0),
            queued: AtomicBool::new(false),
            next: UnsafeCell::new(null_mut()),
            source,
            waiters: IrqTicketLock::new(WaiterList::new()),
        })
    }

    pub fn for_msix(table: &Arc<MsixTable>, entry: usize, affinity: Affinity) -> InvocationResult<Self> {
        if entry >= table.len() {
            return Err(InvocationError::InvalidArgument);
        }
        let block = allocate(1, 1, affinity).map_err(|()| InvocationError::PoolExhausted)?;
        let inner = Self::inner(Source::Msix { table: Arc::clone(table), entry });

        register(block.core, block.base, interrupt_entry, Arc::into_raw(Arc::clone(&inner)) as usize);
        if table.program(entry, &block).is_err() {
            free(block);
            unsafe { Arc::decrement_strong_count(Arc::as_ptr(&inner)) };
            return Err(InvocationError::InvalidArgument);
        }
        Ok(Self { inner, vector: Some(block) })
    }

    pub fn acknowledge(&self) -> u64 { self.inner.pending.swap(0, Ordering::AcqRel) }

    fn take_count(&self, buffer_ptr: usize, ctx: InvokeContext<'_>) -> InvocationResult<usize> {
        let count = self.acknowledge();
        if count == 0 {
            return Ok(0);
        }
        unsafe { ctx.write_buffer(buffer_ptr, &count.to_le_bytes())? };
        Ok(1)
    }

    #[cfg(feature = "diagnostics")]
    pub fn synthetic() -> Self { Self { inner: Self::inner(Source::Synthetic), vector: None } }

    #[cfg(feature = "diagnostics")]
    pub fn fire(&self) {
        let _interrupts_off = crate::interrupts::IrqGuard::new();
        interrupt_entry(Arc::as_ptr(&self.inner) as usize);
    }
}

impl Drop for Interrupt {
    fn drop(&mut self) {
        self.inner.source.mask();
        if let Some(block) = self.vector.take() {
            free(block);
            unsafe { Arc::decrement_strong_count(Arc::as_ptr(&self.inner)) }; // the registration's refcount
        }
        let wakers = self.inner.waiters.lock().take_wakers();
        wake_all(wakers);
    }
}

#[async_trait]
impl KernelObject for Interrupt {
    fn type_name(&self) -> &'static str { "Interrupt" }

    fn as_any(&self) -> &dyn Any { self }

    fn current_signals(&self) -> Signal { if self.inner.pending.load(Ordering::Acquire) != 0 { Signal::READABLE } else { Signal(0) } }

    fn register_waiter(&self, requested: Signal, waiter: &Arc<AsyncWaiter>, waker: &Waker) -> InvocationResult<()> {
        if requested != Signal::READABLE {
            return Err(InvocationError::UnsupportedOperation);
        }
        self.inner.waiters.lock().register(waiter, waker);
        Ok(())
    }

    async fn invoke(&self, invocation: Invocation, _authority: HandleAuthority, ctx: InvokeContext<'_>) -> InvocationResult<usize> {
        match invocation {
            Invocation::Take { buffer_ptr, item_len, max, deadline_ns } => {
                take_buffer(ctx, buffer_ptr, item_len, size_of::<u64>(), max)?;
                take(self, ctx, deadline_ns, || ready(self.take_count(buffer_ptr, ctx))).await
            },
            Invocation::Wait(signal) if signal == Signal::READABLE => ctx.wait(ObjectWaitFuture::new(self, signal)).await,
            _ => Err(InvocationError::UnsupportedOperation),
        }
    }
}
