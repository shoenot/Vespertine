mod disk;

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::mem::offset_of;
use core::task::Waker;

use async_trait::async_trait;
use vespertine_abi::{
    BLOCK_SEGMENTS,
    BlockFlags,
    BlockQueueConfig,
    BlockQueueOp,
    BlockReply,
    BlockRequest,
    BlockRequestKind,
    BlockStatus,
    DmaSegment,
    Invocation,
    Signal,
    WireField,
    AccessRights,
    Delegation,
};

use crate::executor::Executor;
use crate::executor::async_sleep::sleep_async;
use crate::executor::waiter::{
    AsyncWaiter,
    WaiterList,
    wake_all,
};
use crate::memory::Frame4K;
use crate::object::device::{
    DeviceState,
    bytes_of,
};
use crate::object::dma::DmaPins;
use crate::object::invoke::{
    InvocationError,
    InvokeContext,
};
use crate::object::{
    HandleAuthority,
    InvocationResult,
    KernelObject,
    ObjectWaitFuture,
};
use crate::process::current_process;
use crate::storage::blockdev::{
    AsyncBlockDevice,
    BlockCompletion,
    BlockError,
    BlockGeometry,
    BlockOp,
    BlockTransfer,
    SECTOR_SIZE,
};
use crate::object::volume;
use crate::sync::IrqTicketLock;
use crate::klogln;
pub use disk::Disk;

const MAX_DEPTH: u32 = 1024;
const RESTART_DEADLINE_MS: usize = 30_000;

#[derive(Debug)]
struct QueuedRequest {
    op: BlockOp,
    completion: Arc<BlockCompletion>,
}

#[derive(Debug)]
struct Slot {
    generation: u32,
    request: Option<QueuedRequest>,
}

#[derive(Debug)]
struct QueueState {
    attached: bool,
    /// no driver came back in time
    failing: bool,
    epoch: u64,
    pending: VecDeque<QueuedRequest>,
    slots: Vec<Slot>,
    free: Vec<u32>,
    waiters: WaiterList,
}

static DISKS: IrqTicketLock<Vec<Arc<Disk>>> = IrqTicketLock::new(Vec::new());

fn geometry(config: &BlockQueueConfig) -> InvocationResult<BlockGeometry> {
    let block = config.logical_block_size;
    let valid = block.is_power_of_two()
        && (SECTOR_SIZE..=4096).contains(&block)
        && config.sectors != 0
        && config.sectors % u64::from(block / SECTOR_SIZE) == 0
        && (1..=BLOCK_SEGMENTS as u32).contains(&config.max_segments)
        && (1..=MAX_DEPTH).contains(&config.depth);
    if !valid {
        return Err(InvocationError::InvalidArgument);
    }
    Ok(BlockGeometry {
        sectors: config.sectors,
        logical_block_size: block,
        max_segments: config.max_segments as usize,
        read_only: config.flags.contains(BlockFlags::READ_ONLY),
        can_flush: config.flags.contains(BlockFlags::FLUSH),
    })
}

#[derive(Debug)]
pub(crate) struct BlockQueue {
    geometry: BlockGeometry,
    state: IrqTicketLock<QueueState>,
}

fn describe(id: u64, op: &BlockOp) -> BlockRequest {
    let (kind, sector, segments) = match op {
        BlockOp::Read { sector, segments } => (BlockRequestKind::Read, *sector, segments.as_slice()),
        BlockOp::Write { sector, segments } => (BlockRequestKind::Write, *sector, segments.as_slice()),
        BlockOp::Flush => (BlockRequestKind::Flush, 0, [].as_slice()),
    };

    let mut runs = [DmaSegment { address: 0, len: 0 }; BLOCK_SEGMENTS];
    let mut count = 0;
    for segment in segments {
        let (address, len) = (segment.phys() as u64, segment.len() as u64);
        if count != 0 && runs[count - 1].address + runs[count - 1].len == address {
            runs[count - 1].len += len;
        } else {
            runs[count] = DmaSegment { address, len };
            count += 1;
        }
    }
    BlockRequest { id, sector, kind, segment_count: count as u32, reserved: 0, segments: runs }
}

impl BlockQueue {
    fn new(geometry: BlockGeometry) -> Arc<Self> {
        let state = QueueState {
            attached: false,
            failing: false,
            epoch: 0,
            pending: VecDeque::new(),
            slots: Vec::new(),
            free: Vec::new(),
            waiters: WaiterList::new(),
        };
        Arc::new(Self { geometry, state: IrqTicketLock::new(state) })
    }

    fn attach(&self, depth: u32) -> InvocationResult<()> {
        let mut state = self.state.lock();
        if state.attached {
            return Err(InvocationError::ResourceBusy);
        }
        state.attached = true;
        state.failing = false;
        state.epoch += 1;
        state.slots.resize_with(depth as usize, || Slot { generation: 0, request: None });
        state.free = (0..depth).rev().collect();
        Ok(())
    }

    /// puts unfinished requests back in line. returns the frames the device may still be using
    fn detach(&self) -> (Vec<Arc<Frame4K>>, u64) {
        let mut guard = self.state.lock();
        let state = &mut *guard;
        state.attached = false;
        state.free.clear();

        let mut frames = Vec::new();
        for slot in state.slots.iter_mut().rev() {
            let Some(request) = slot.request.take() else { continue };
            slot.generation = slot.generation.wrapping_add(1);
            frames.extend(request.op.frames());
            state.pending.push_front(request);
        }
        (frames, state.epoch)
    }

    /// fails everything still waiting, unless a driver attached since `epoch`
    fn expire(&self, epoch: u64) {
        let pending = {
            let mut state = self.state.lock();
            if state.attached || state.epoch != epoch {
                return;
            }
            state.failing = true;
            core::mem::take(&mut state.pending)
        };
        for request in pending {
            request.completion.finish(Err(BlockError::Io));
        }
    }

    fn next(&self) -> Option<BlockRequest> {
        let mut guard = self.state.lock();
        let state = &mut *guard;
        let index = *state.free.last()?;
        let request = state.pending.pop_front()?;
        state.free.pop();

        let slot = &mut state.slots[index as usize];
        let record = describe(u64::from(slot.generation) << 32 | u64::from(index), &request.op);
        slot.request = Some(request);
        Some(record)
    }

    fn complete(&self, id: u64, status: BlockStatus) -> InvocationResult<()> {
        let index = id as u32;
        let request = {
            let mut guard = self.state.lock();
            let state = &mut *guard;
            let slot = state.slots.get_mut(index as usize).ok_or(InvocationError::InvalidArgument)?;
            if slot.generation != (id >> 32) as u32 {
                return Err(InvocationError::InvalidArgument);
            }
            let request = slot.request.take().ok_or(InvocationError::InvalidArgument)?;
            slot.generation = slot.generation.wrapping_add(1);
            state.free.push(index);
            request
        };

        #[cfg(feature = "diagnostics")]
        let status = if matches!(request.op, BlockOp::Flush) { diagnose_flush(status) } else { status };

        drop(request.op);
        request.completion.finish(match status {
            BlockStatus::Ok => Ok(()),
            BlockStatus::Io => Err(BlockError::Io),
            BlockStatus::Unsupported => Err(BlockError::Unsupported),
        });
        Ok(())
    }
}

impl AsyncBlockDevice for BlockQueue {
    fn geometry(&self) -> BlockGeometry { self.geometry }

    fn submit(&self, op: BlockOp) -> BlockTransfer {
        if let Err(error) = self.geometry.check(&op) {
            return BlockTransfer::failed(error);
        }

        let completion = BlockCompletion::new();
        let wakers = {
            let mut state = self.state.lock();
            if state.failing {
                return BlockTransfer::failed(BlockError::Io);
            }
            state.pending.push_back(QueuedRequest { op, completion: completion.clone() });
            if state.free.is_empty() { Vec::new() } else { state.waiters.take_wakers() }
        };
        wake_all(wakers);
        BlockTransfer::new(completion)
    }
}

/// driver's end, dropping it closes the queue
#[derive(Debug)]
pub(crate) struct BlockServer {
    queue: Arc<BlockQueue>,
    disk: Arc<Disk>,
    device: Arc<DeviceState>,
}

impl BlockServer {
    pub fn new(device: &Arc<DeviceState>, config: BlockQueueConfig) -> InvocationResult<Self> {
        let geometry = geometry(&config)?;
        let (node, unit) = (device.node(), config.unit);

        let disk = {
            let mut disks = DISKS.lock();
            match disks.iter().find(|disk| disk.node == node && disk.unit == unit) {
                Some(disk) if disk.queue.geometry != geometry => return Err(InvocationError::InvalidArgument),
                Some(disk) => disk.clone(),
                None => {
                    let disk = Arc::new(Disk::new(node, unit, BlockQueue::new(geometry)));
                    disks.push(disk.clone());
                    disk
                },
            }
        };
        disk.queue.attach(config.depth)?;
        Ok(Self { queue: disk.queue.clone(), disk, device: Arc::clone(device) })
    }

    fn exchange(&self, replies_ptr: usize, replies_len: usize, requests_ptr: usize, requests_max: usize, ctx: InvokeContext<'_>) -> InvocationResult<usize> {
        const REPLY: usize = size_of::<BlockReply>();
        const REQUEST: usize = size_of::<BlockRequest>();

        if replies_len > MAX_DEPTH as usize || requests_max > MAX_DEPTH as usize {
            return Err(InvocationError::InvalidArgument);
        }
        if requests_max != 0 {
            ctx.validate_buffer(requests_ptr, requests_max * REQUEST)?;
        }

        for index in 0..replies_len {
            let mut bytes = [0u8; REPLY];
            unsafe { ctx.read_buffer(replies_ptr + index * REPLY, &mut bytes)? };
            let reply = BlockReply::decode(&bytes, 0).map_err(|_| InvocationError::InvalidArgument)?;
            self.queue.complete(reply.id, reply.status)?;
        }

        let mut taken = 0;
        while taken < requests_max {
            let Some(request) = self.queue.next() else { break };
            let len = offset_of!(BlockRequest, segments) + request.segment_count as usize * size_of::<DmaSegment>();
            let written = unsafe { ctx.write_buffer(requests_ptr + taken * REQUEST, &bytes_of(&request)[..len]) };
            if let Err(error) = written {
                self.queue.complete(request.id, BlockStatus::Io)?;
                return Err(error);
            }
            taken += 1;
        }
        Ok(taken)
    }
}

impl Drop for BlockServer {
    fn drop(&mut self) {
        let (frames, epoch) = self.queue.detach();
        if !frames.is_empty() {
            self.device.release_pins(DmaPins::from_frames(frames));
        }
        let queue = self.queue.clone();
        Executor::new().spawn(async move {
            sleep_async(RESTART_DEADLINE_MS).await;
            queue.expire(epoch);
        });
    }
}

#[async_trait]
impl KernelObject for BlockServer {
    fn type_name(&self) -> &'static str { "BlockQueue" }

    fn current_signals(&self) -> Signal {
        let state = self.queue.state.lock();
        if state.pending.is_empty() || state.free.is_empty() { Signal(0) } else { Signal::READABLE }
    }

    fn register_waiter(&self, requested: Signal, waiter: &Arc<AsyncWaiter>, waker: &Waker) -> InvocationResult<()> {
        if requested != Signal::READABLE {
            return Err(InvocationError::UnsupportedOperation);
        }
        self.queue.state.lock().waiters.register(waiter, waker);
        Ok(())
    }

    async fn invoke(&self, invocation: Invocation, _authority: HandleAuthority, ctx: InvokeContext<'_>) -> InvocationResult<usize> {
        match invocation {
            Invocation::BlockQueue(BlockQueueOp::Exchange { replies_ptr, replies_len, requests_ptr, requests_max }) => {
                self.exchange(replies_ptr, replies_len, requests_ptr, requests_max, ctx)
            },
            Invocation::BlockQueue(BlockQueueOp::OpenDisk) => {
                let process = current_process().ok_or(InvocationError::InvalidHandle)?;
                let authority = HandleAuthority::direct(AccessRights::READ | AccessRights::CREATE, Delegation::Inheritable);
                Ok(process.handles.write().insert_with_authority(self.disk.clone(), authority).0)
            },
            Invocation::Wait(signal) if signal == Signal::READABLE => ctx.wait(ObjectWaitFuture::new(self, signal)).await,
            _ => Err(InvocationError::UnsupportedOperation),
        }
    }
}

#[cfg(feature = "diagnostics")]
mod tests;

#[cfg(feature = "diagnostics")]
pub(crate) fn run_diagnostic_tests() { tests::run(); }

#[cfg(feature = "diagnostics")]
pub(crate) static DIAGNOSTIC_FLUSH_COUNT: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);

#[cfg(feature = "diagnostics")]
pub(crate) static DIAGNOSTIC_FAIL_FLUSH: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

#[cfg(feature = "diagnostics")]
fn diagnose_flush(status: BlockStatus) -> BlockStatus {
    use core::sync::atomic::Ordering::SeqCst;
    if DIAGNOSTIC_FAIL_FLUSH.swap(false, SeqCst) {
        return BlockStatus::Io;
    }
    if status == BlockStatus::Ok {
        DIAGNOSTIC_FLUSH_COUNT.fetch_add(1, SeqCst);
    }
    status
}
