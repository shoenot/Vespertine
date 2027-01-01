use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;
use core::fmt::Debug;
use core::pin::Pin;
use core::ptr::copy_nonoverlapping;
use core::task::{
    Context,
    Poll,
};

use crate::executor::async_mutex::AsyncMutex;
use crate::executor::waiter::AsyncWaiter;
use crate::memory::{
    DIRECT_MAP_OFFSET,
    Frame4K,
    PAGE_SIZE_4K,
};
use crate::sync::IrqTicketLock;

pub const SECTOR_SIZE: u32 = 512;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockError {
    InvalidRequest,
    Unsupported,
    ReadOnly,
    OutOfMemory,
    Busy,
    Io,
}

#[derive(Debug)]
pub enum BlockOp {
    Read { sector: u64, segments: Vec<Segment> },
    Write { sector: u64, segments: Vec<Segment> },
    Flush,
}

impl BlockOp {
    pub fn frames(&self) -> Vec<Arc<Frame4K>> {
        match self {
            Self::Read { segments, .. } | Self::Write { segments, .. } => segments.iter().map(|seg| seg.frame.clone()).collect(),
            Self::Flush => Vec::new(),
        }
    }
}

#[derive(Debug)]
pub struct BlockCompletion {
    result: IrqTicketLock<Option<Result<(), BlockError>>>,
    waiter: Arc<AsyncWaiter>,
}

impl BlockCompletion {
    pub fn new() -> Arc<Self> { Arc::new(Self { result: IrqTicketLock::new(None), waiter: AsyncWaiter::new() }) }

    pub fn finish(&self, result: Result<(), BlockError>) {
        *self.result.lock() = Some(result);
        self.waiter.wake();
    }

    fn result(&self) -> Option<Result<(), BlockError>> { *self.result.lock() }
}

#[derive(Debug, Clone)]
pub struct Segment {
    frame: Arc<Frame4K>,
    offset: usize,
    len: usize,
}

impl Segment {
    pub fn new(frame: Arc<Frame4K>, offset: usize, len: usize) -> Self {
        assert!(len != 0 && offset + len <= PAGE_SIZE_4K, "block segment outside its frame");
        Self { frame, offset, len }
    }

    pub fn phys(&self) -> usize { self.frame.phys() + self.offset }

    pub fn len(&self) -> usize { self.len }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlockGeometry {
    pub sectors: u64,
    pub logical_block_size: u32,
    pub max_segments: usize,
    pub read_only: bool,
    pub can_flush: bool,
}

impl BlockGeometry {
    pub fn sectors_per_logical_block(&self) -> u64 { u64::from(self.logical_block_size / SECTOR_SIZE) }

    pub fn check(&self, op: &BlockOp) -> Result<(), BlockError> {
        let (sector, segments) = match op {
            BlockOp::Flush => return if self.can_flush { Ok(()) } else { Err(BlockError::Unsupported) },
            BlockOp::Write { .. } if self.read_only => return Err(BlockError::ReadOnly),
            BlockOp::Read { sector, segments } | BlockOp::Write { sector, segments } => (*sector, segments),
        };

        let bytes: usize = segments.iter().map(Segment::len).sum();
        let sectors = bytes as u64 / u64::from(SECTOR_SIZE);
        let aligned = bytes % self.logical_block_size as usize == 0 && sector % self.sectors_per_logical_block() == 0;
        let in_range = sector.checked_add(sectors).is_some_and(|end| end <= self.sectors);

        if bytes == 0 || !aligned || !in_range || segments.len() > self.max_segments {
            return Err(BlockError::InvalidRequest);
        }
        Ok(())
    }
}

#[derive(Debug)]
pub struct BlockTransfer {
    completion: Arc<BlockCompletion>,
}

impl BlockTransfer {
    pub fn new(completion: Arc<BlockCompletion>) -> Self { Self { completion } }

    pub fn failed(error: BlockError) -> Self {
        let completion = BlockCompletion::new();
        completion.finish(Err(error));
        Self { completion }
    }
}

impl Future for BlockTransfer {
    type Output = Result<(), BlockError>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        if let Some(result) = self.completion.result() {
            return Poll::Ready(result);
        }
        self.completion.waiter.register(cx.waker());
        self.completion.result().map_or(Poll::Pending, Poll::Ready)
    }
}

impl Drop for BlockTransfer {
    fn drop(&mut self) { self.completion.waiter.deactivate(); }
}

pub trait AsyncBlockDevice: Send + Sync + Debug {
    fn geometry(&self) -> BlockGeometry;

    /// request owns its frames until the device is finished with them, even if the returned transfer is dropped
    fn submit(&self, op: BlockOp) -> BlockTransfer;

    fn read(&self, sector: u64, segment: Segment) -> BlockTransfer { self.submit(BlockOp::Read { sector, segments: vec![segment] }) }

    fn write(&self, sector: u64, segment: Segment) -> BlockTransfer { self.submit(BlockOp::Write { sector, segments: vec![segment] }) }

    fn flush(&self) -> BlockTransfer { self.submit(BlockOp::Flush) }
}

/// joins neighbouring blocks into requests as large as the device takes
pub struct BlockBatch<'a> {
    device: &'a dyn AsyncBlockDevice,
    op: fn(u64, Vec<Segment>) -> BlockOp,
    max_segments: usize,
    start: u64,
    end: u64,
    segments: Vec<Segment>,
    transfers: Vec<BlockTransfer>,
}

impl<'a> BlockBatch<'a> {
    pub fn new(device: &'a dyn AsyncBlockDevice, op: fn(u64, Vec<Segment>) -> BlockOp) -> Self {
        let max_segments = device.geometry().max_segments;
        Self { device, op, max_segments, start: 0, end: 0, segments: Vec::new(), transfers: Vec::new() }
    }

    pub fn push(&mut self, sector: u64, segment: Segment) {
        if sector != self.end || self.segments.len() == self.max_segments {
            self.submit();
        }
        if self.segments.is_empty() {
            self.start = sector;
        }
        self.end = sector + segment.len() as u64 / u64::from(SECTOR_SIZE);
        self.segments.push(segment);
    }

    fn submit(&mut self) {
        if !self.segments.is_empty() {
            let segments = core::mem::take(&mut self.segments);
            self.transfers.push(self.device.submit((self.op)(self.start, segments)));
        }
    }

    /// waits for every request, even after one fails
    pub async fn finish(mut self) -> Result<(), BlockError> {
        self.submit();
        let mut result = Ok(());
        for transfer in self.transfers {
            result = result.and(transfer.await);
        }
        result
    }
}

#[derive(Debug)]
struct CacheEntry {
    block_id: Option<usize>,
    referenced: bool,
    dirty: bool,
    pending_write: Option<BlockTransfer>,
    frame: Arc<Frame4K>,
}

#[derive(Debug)]
pub struct BlockCache {
    device: Arc<dyn AsyncBlockDevice>,
    block_size: usize,
    sectors_per_block: u64,
    inner: AsyncMutex<BlockCacheInner>,
}

#[derive(Debug)]
struct BlockCacheInner {
    entries: Vec<CacheEntry>,
    clock_hand: usize,
}

impl BlockCacheInner {
    fn find(&self, block_id: usize) -> Option<usize> { self.entries.iter().position(|entry| entry.block_id == Some(block_id)) }

    fn victim(&mut self, reserved: &[usize]) -> usize {
        if let Some(index) = self.entries.iter().position(|entry| entry.block_id.is_none()) {
            return index;
        }

        loop {
            let index = self.clock_hand;
            self.clock_hand = (index + 1) % self.entries.len();
            if !reserved.contains(&index) && !core::mem::replace(&mut self.entries[index].referenced, false) {
                return index;
            }
        }
    }
}

impl BlockCache {
    pub fn new(device: Arc<dyn AsyncBlockDevice>, block_size: usize, num_entries: usize) -> Option<Self> {
        assert!(num_entries > 0 && block_size <= PAGE_SIZE_4K);
        let mut entries = Vec::with_capacity(num_entries);
        for _ in 0..num_entries {
            let frame = Arc::new(Frame4K::allocate_zeroed()?);
            entries.push(CacheEntry { block_id: None, referenced: false, dirty: false, pending_write: None, frame });
        }
        let sectors_per_block = block_size as u64 / u64::from(SECTOR_SIZE);
        Some(Self { device, block_size, sectors_per_block, inner: AsyncMutex::new(BlockCacheInner { entries, clock_hand: 0 }) })
    }

    fn sector(&self, block_id: usize) -> u64 { block_id as u64 * self.sectors_per_block }

    async fn finish_write(entry: &mut CacheEntry) -> Result<(), BlockError> {
        if let Some(transfer) = entry.pending_write.as_mut() {
            let result = transfer.await;
            entry.pending_write = None;
            result?;
            entry.dirty = false;
        }
        Ok(())
    }

    fn start_write(&self, entry: &mut CacheEntry) {
        if !entry.dirty || entry.pending_write.is_some() {
            return;
        }
        let block_id = entry.block_id.expect("dirty cache entry without a block");
        let segment = Segment::new(entry.frame.clone(), 0, self.block_size);
        entry.pending_write = Some(self.device.write(self.sector(block_id), segment));
    }

    async fn flush_entry(&self, entry: &mut CacheEntry) -> Result<(), BlockError> {
        self.start_write(entry);
        Self::finish_write(entry).await
    }

    async fn load_entry(&self, inner: &mut BlockCacheInner, block_id: usize, reserved: &[usize]) -> Result<usize, BlockError> {
        if let Some(index) = inner.find(block_id) {
            return Ok(index);
        }

        let index = inner.victim(reserved);
        let entry = &mut inner.entries[index];
        self.flush_entry(entry).await?;

        let frame = Arc::new(Frame4K::allocate().ok_or(BlockError::OutOfMemory)?);
        self.device.read(self.sector(block_id), Segment::new(frame.clone(), 0, self.block_size)).await?;

        entry.frame = frame;
        entry.block_id = Some(block_id);
        Ok(index)
    }

    /// load and reserve every block before editing any of them
    /// the edit callback runs under the cache lock and must be infallible
    pub(crate) async fn update_blocks(&self, blocks: &[usize], mut edit: impl FnMut(usize, &mut [u8]) + Send) -> Result<(), BlockError> {
        let mut inner = self.inner.lock().await;
        let mut reserved = [0; 8];
        if blocks.len() > inner.entries.len() || blocks.len() > reserved.len() {
            return Err(BlockError::InvalidRequest);
        }
        for (position, &block) in blocks.iter().enumerate() {
            if blocks[..position].contains(&block) {
                return Err(BlockError::InvalidRequest);
            }
            let slot = self.load_entry(&mut inner, block, &reserved[..position]).await?;
            Self::finish_write(&mut inner.entries[slot]).await?;
            reserved[position] = slot;
        }

        for (&block, slot) in blocks.iter().zip(reserved) {
            let entry = &mut inner.entries[slot];
            edit(block, unsafe { core::slice::from_raw_parts_mut(entry.frame.virt() as *mut u8, self.block_size) });
            entry.referenced = true;
            entry.dirty = true;
        }
        Ok(())
    }

    pub async fn read_block(&self, block_id: usize, dest_phys: u64) -> Result<(), BlockError> {
        let mut inner = self.inner.lock().await;
        let index = self.load_entry(&mut inner, block_id, &[]).await?;
        let entry = &mut inner.entries[index];
        entry.referenced = true;
        let dest = dest_phys as usize + *DIRECT_MAP_OFFSET;
        unsafe { copy_nonoverlapping(entry.frame.virt() as *const u8, dest as *mut u8, self.block_size) };
        Ok(())
    }

    pub async fn write_block(&self, block_id: usize, src_phys: u64) -> Result<(), BlockError> {
        let mut inner = self.inner.lock().await;
        let index = match inner.find(block_id) {
            Some(index) => {
                Self::finish_write(&mut inner.entries[index]).await?;
                index
            },
            None => {
                let index = inner.victim(&[]);
                self.flush_entry(&mut inner.entries[index]).await?;
                index
            },
        };

        let entry = &mut inner.entries[index];
        let src = src_phys as usize + *DIRECT_MAP_OFFSET;
        unsafe { copy_nonoverlapping(src as *const u8, entry.frame.virt() as *mut u8, self.block_size) };
        entry.block_id = Some(block_id);
        entry.referenced = true;
        entry.dirty = true;
        Ok(())
    }

    pub async fn flush(&self) -> Result<(), BlockError> {
        let mut inner = self.inner.lock().await;
        for entry in &mut inner.entries {
            self.start_write(entry);
        }
        let mut result = Ok(());
        for entry in &mut inner.entries {
            result = result.and(Self::finish_write(entry).await);
        }
        result
    }

    pub async fn invalidate(&self, block_id: usize) {
        let mut inner = self.inner.lock().await;
        if let Some(index) = inner.find(block_id) {
            let entry = &mut inner.entries[index];

            // wait for a submitted write to finish before allowing block reuse.
            // its status is irrelevant because the old contents are being discarded.
            let _ = Self::finish_write(entry).await;
            entry.block_id = None;
            entry.dirty = false;
            entry.referenced = false;
        }
    }
}
