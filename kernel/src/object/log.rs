use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;
use core::future::ready;
use core::mem::{
    self,
    offset_of,
};
use core::slice;
use core::task::Waker;

use async_trait::async_trait;
use vespertine_abi::{
    Invocation,
    LogHeader,
    LogLevel,
    LogOp,
    LogRecord,
    MAX_LOG_MESSAGE_BYTES,
    PROC_NAME_LEN_MAX,
    Signal,
};

use crate::executor::waiter::{
    AsyncWaiter,
    WaiterList,
    wake_all,
};
use crate::object::invoke::{
    InvocationError,
    InvokeContext,
};
use crate::object::{
    HandleAuthority,
    InvocationResult,
    KernelObject,
    take,
    take_buffer,
};
use crate::process::current_process;
use crate::sync::IrqTicketLock;
use crate::time::get_uptime_ns;

const RING_RECORDS: usize = 2048;
const RING_BYTES: usize = 256 * 1024;

#[derive(Debug)]
struct Ring {
    headers: VecDeque<LogHeader>,
    text: VecDeque<u8>,
    dropped: u64,
    waiters: WaiterList,
}

impl Ring {
    fn push(&mut self, header: LogHeader, name: &[u8], message: &[u8]) {
        while self.headers.len() == RING_RECORDS || self.text.len() + header.text_len() > RING_BYTES {
            let Some(oldest) = self.headers.pop_front() else { break };
            self.text.drain(..oldest.text_len());
            self.dropped += 1;
        }
        self.text.extend(name);
        self.text.extend(message);
        self.headers.push_back(header);
    }

    fn pop(&mut self, text: &mut Vec<u8>) -> Option<LogHeader> {
        let header = self.headers.pop_front()?;
        text.clear();
        text.extend(self.text.drain(..header.text_len()));
        Some(LogHeader { dropped: mem::take(&mut self.dropped), ..header })
    }
}

#[derive(Debug)]
pub struct LogRing(IrqTicketLock<Ring>);

impl LogRing {
    pub fn new() -> Self {
        Self(IrqTicketLock::new(Ring {
            headers: VecDeque::with_capacity(RING_RECORDS),
            text: VecDeque::with_capacity(RING_BYTES),
            dropped: 0,
            waiters: WaiterList::new(),
        }))
    }

    fn append(&self, level: LogLevel, message_ptr: usize, message_len: usize, ctx: InvokeContext<'_>) -> InvocationResult<usize> {
        if !(1..=MAX_LOG_MESSAGE_BYTES).contains(&message_len) {
            return Err(InvocationError::InvalidArgument);
        }
        let mut message = vec![0; message_len];
        unsafe { ctx.read_buffer(message_ptr, &mut message)? };

        let sender = current_process().ok_or(InvocationError::InvalidHandle)?;
        let mut name = [0; PROC_NAME_LEN_MAX];
        let name_len = {
            let current = sender.proc_name.lock();
            let len = current.floor_char_boundary(name.len());
            name[..len].copy_from_slice(&current.as_bytes()[..len]);
            len
        };

        let wakers = {
            let mut ring = self.0.lock();
            let header = LogHeader {
                dropped: 0,
                uptime_ns: get_uptime_ns() as u64,
                pid: sender.proc_id as u64,
                user: sender.credentials.user(),
                level,
                reserved: 0,
                name_len: name_len as u16,
                message_len: message_len as u16,
            };
            ring.push(header, &name[..name_len], &message);
            ring.waiters.take_wakers()
        };
        wake_all(wakers);
        Ok(message_len)
    }

    fn drain(&self, buffer_ptr: usize, max: usize, ctx: InvokeContext<'_>) -> InvocationResult<usize> {
        let mut text = Vec::with_capacity(PROC_NAME_LEN_MAX + MAX_LOG_MESSAGE_BYTES);
        for taken in 0..max {
            let Some(header) = self.0.lock().pop(&mut text) else { return Ok(taken) };
            let (name, message) = text.split_at(usize::from(header.name_len));
            let record = buffer_ptr + taken * size_of::<LogRecord>();
            unsafe {
                let header = slice::from_raw_parts((&raw const header).cast::<u8>(), size_of::<LogHeader>());
                ctx.write_buffer(record, header)?;
                ctx.write_buffer(record + offset_of!(LogRecord, name), name)?;
                ctx.write_buffer(record + offset_of!(LogRecord, message), message)?;
            }
        }
        Ok(max)
    }
}

#[async_trait]
impl KernelObject for LogRing {
    fn type_name(&self) -> &'static str { "LogRing" }

    fn current_signals(&self) -> Signal { if self.0.lock().headers.is_empty() { Signal(0) } else { Signal::READABLE } }

    fn register_waiter(&self, requested: Signal, waiter: &Arc<AsyncWaiter>, waker: &Waker) -> InvocationResult<()> {
        if requested != Signal::READABLE {
            return Err(InvocationError::UnsupportedOperation);
        }
        self.0.lock().waiters.register(waiter, waker);
        Ok(())
    }

    async fn invoke(&self, invocation: Invocation, _authority: HandleAuthority, ctx: InvokeContext<'_>) -> InvocationResult<usize> {
        match invocation {
            Invocation::Log(LogOp::Append { level, message_ptr, message_len }) => self.append(level, message_ptr, message_len, ctx),
            Invocation::Take { buffer_ptr, item_len, max, deadline_ns } => {
                take_buffer(ctx, buffer_ptr, item_len, size_of::<LogRecord>(), max)?;
                take(self, ctx, deadline_ns, || ready(self.drain(buffer_ptr, max, ctx))).await
            },
            _ => Err(InvocationError::UnsupportedOperation),
        }
    }
}

#[cfg(feature = "diagnostics")]
pub(crate) fn run_diagnostic_tests() {
    let log = LogRing::new();
    let ctx = InvokeContext::kernel();
    let message = vec![b'x'; MAX_LOG_MESSAGE_BYTES];
    let last = b"last";
    let writes = RING_BYTES / MAX_LOG_MESSAGE_BYTES;
    for _ in 0..writes {
        log.append(LogLevel::Info, message.as_ptr() as usize, message.len(), ctx).unwrap();
    }
    log.append(LogLevel::Error, last.as_ptr() as usize, last.len(), ctx).unwrap();

    let mut record = vec![LogRecord::zeroed()];
    let mut kept = 0;
    let mut dropped = 0;
    while log.drain(record.as_mut_ptr() as usize, 1, ctx).unwrap() == 1 {
        assert_eq!(record[0].header.pid, current_process().unwrap().proc_id as u64);
        assert!(kept == 0 || record[0].header.dropped == 0);
        kept += 1;
        dropped += record[0].header.dropped;
    }
    assert!(dropped > 0);
    assert_eq!(kept + dropped, writes as u64 + 1);
    assert_eq!((record[0].header.level, record[0].message()), (LogLevel::Error, last.as_slice()));
}
