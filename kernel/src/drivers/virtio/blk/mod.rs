use alloc::sync::Arc;
use alloc::vec::Vec;
use core::cmp;
use core::iter;
use core::ptr::{
    addr_of,
    addr_of_mut,
    read_volatile,
    write_bytes,
    write_volatile,
};
use core::sync::atomic::{
    AtomicBool,
    AtomicPtr,
    Ordering,
    fence,
};
use hal::interrupts::{
    disable_interrupts,
    enable_interrupts,
    interrupts_enabled,
};
use vespertine_hw::pci::regs::{
    Command,
    header,
};

use crate::cpu::{
    NUM_CORES,
    current_core_id,
    current_core_mut,
};
use crate::drivers::pci::config::{
    read_16,
    write_16,
};
use crate::drivers::pci::msi::MsixTable;
use crate::drivers::virtio::mmio::{
    VirtioBlockDriver,
    init_virtio,
};
use crate::interrupts::alloc::{
    Affinity,
    VectorBlock,
    allocate,
    free,
};
use crate::interrupts::trap::register;
use crate::memory::{
    ALLOCATOR,
    DIRECT_MAP_OFFSET,
    PhysBuffer,
};
use crate::process::KERNEL_PROCESS;
use crate::sched::dispatch::{
    cancel_block_if_awoken,
    spawn_kernel_thread,
    wake_thread,
};
use crate::sched::priority::ThreadPriority;
use crate::sched::{
    Thread,
    ThreadState,
};
use vespertine_hw::blockdev::virtio::{
    BlkConfig,
    BlkFeatures,
};

use crate::storage::blockdev::{
    AsyncBlockDevice,
    BlockCompletion,
    BlockError,
    BlockGeometry,
    BlockOp,
    BlockTransfer,
    SECTOR_SIZE,
    Segment,
};
use crate::sync::IrqTicketLock;
use crate::{
    klogln,
    time,
};

#[repr(C, packed)]
pub struct VqDescriptor {
    pub addr: u64,
    pub len: u32,
    pub flags: u16,
    pub next: u16,
}

#[repr(C, packed)]
#[derive(Debug)]
pub struct VqAvailableRing {
    pub flags: *mut u16,
    pub idx: *mut u16,
    pub ring: *mut u16,
    pub _used_event: *mut u16,
}

#[repr(C, packed)]
#[derive(Debug)]
pub struct VqUsedRing {
    pub flags: *mut u16,
    pub idx: *mut u16,
    pub ring: *mut VqUsedElem,
    pub _avail_event: *mut u16,
}

#[repr(C, packed)]
#[derive(Debug)]
pub struct VqUsedElem {
    id: u32,
    len: u32,
}

#[repr(C)]
#[derive(Debug)]
pub struct Virtqueue {
    pub desc: *mut VqDescriptor,
    pub available: VqAvailableRing,
    pub used: VqUsedRing,

    // phys addrs for cleanup and tracking
    pub desc_phys: usize,
    pub av_phys: usize,
    pub used_phys: usize,

    // alloc orders for deallocation
    pub desc_order: usize,
    pub av_order: usize,
    pub used_order: usize,

    pub queue_size: u16,
    pub free_head: u16,
    pub last_seen_used: u16,
    pub queue_notify_off: u16,

    pub requests: Vec<Option<BlockRequest>>,
}

impl Drop for Virtqueue {
    fn drop(&mut self) {
        // auto release when dropped
        let allocator = &crate::memory::ALLOCATOR;
        allocator.free_order(self.desc_phys, self.desc_order);
        allocator.free_order(self.av_phys, self.av_order);
        allocator.free_order(self.used_phys, self.used_order);
    }
}

#[derive(Debug)]
pub struct VirtqueueState {
    pub vq: IrqTicketLock<Virtqueue>,
    pub worker_tcb: AtomicPtr<Thread>,
    pub has_interrupts: AtomicBool,
    pub awoken: AtomicBool,
}

#[derive(Debug)]
pub struct VirtioBlockDevice {
    pub driver: VirtioBlockDriver,
    pub queues: Vec<VirtqueueState>,
    pub msix: Option<MsixTable>,
    pub vectors: Vec<(usize, VectorBlock)>,
    pub geometry: BlockGeometry,
}

const VIRTIO_MSI_NO_VECTOR: u16 = 0xFFFF;

unsafe fn bind_queue_vector(drv: &VirtioBlockDriver, msix: &MsixTable, i: usize, state: &VirtqueueState) -> Option<VectorBlock> {
    unsafe {
        if i >= msix.len() {
            return None;
        };
        let cores = *NUM_CORES;
        // fall back if core fails
        let block = allocate(1, 1, Affinity::Core((i % cores) as u32)).or_else(|()| allocate(1, 1, Affinity::Any)).ok()?;
        register(block.core, block.base, virtio_blk_irq_handler, state as *const VirtqueueState as usize);
        if msix.program(i, block.core, block.base).is_err() {
            free(block);
            return None;
        }

        let cfg = &mut *drv.common_cfg;
        write_volatile(addr_of_mut!(cfg.queue_select), i as u16);
        write_volatile(addr_of_mut!(cfg.queue_msix_vector), i as u16);
        // the device reports NO_VECTOR if it couldn't take the mapping
        if read_volatile(addr_of_mut!(cfg.queue_msix_vector)) != i as u16 {
            msix.mask(i);
            free(block);
            return None;
        }
        Some(block)
    }
}

#[derive(Debug)]
pub struct BlockRequest {
    descs: Vec<u16>,
    header: PhysBuffer,
    segments: Vec<Segment>,
    completion: Arc<BlockCompletion>,
}

fn calculate_order(bytes: usize) -> usize {
    let mut order = 0;
    while (1 << order) * 4096 < bytes {
        order += 1;
    }
    order
}

pub fn perform_handshake(drv: &VirtioBlockDriver) {
    unsafe {
        let cfg = &mut *drv.common_cfg;
        let status_ptr = addr_of_mut!(cfg.device_status) as *mut u8;
        write_volatile(status_ptr, 0);
        let mut scratch = read_volatile(status_ptr);
        write_volatile(status_ptr, scratch | 1); // acknowledgement
        scratch = read_volatile(status_ptr);
        write_volatile(status_ptr, scratch | 2); // driver
    }
}

const SUPPORTED_FEATURES: BlkFeatures = BlkFeatures::VERSION_1
    .union(BlkFeatures::EVENT_IDX)
    .union(BlkFeatures::SEG_MAX)
    .union(BlkFeatures::RO)
    .union(BlkFeatures::BLK_SIZE)
    .union(BlkFeatures::FLUSH)
    .union(BlkFeatures::MQ);

pub fn negotiate_features(drv: &VirtioBlockDriver) -> BlkFeatures {
    let cfg = drv.common_cfg;
    unsafe {
        write_volatile(addr_of_mut!((*cfg).dev_feature_select), 0);
        let low = read_volatile(addr_of!((*cfg).dev_feature));
        write_volatile(addr_of_mut!((*cfg).dev_feature_select), 1);
        let high = read_volatile(addr_of!((*cfg).dev_feature));

        let offered = BlkFeatures(u64::from(high) << 32 | u64::from(low));
        let accepted = offered.intersection(SUPPORTED_FEATURES);

        write_volatile(addr_of_mut!((*cfg).driv_feature_select), 0);
        write_volatile(addr_of_mut!((*cfg).driv_feature), accepted.0 as u32);
        write_volatile(addr_of_mut!((*cfg).driv_feature_select), 1);
        write_volatile(addr_of_mut!((*cfg).driv_feature), (accepted.0 >> 32) as u32);
        accepted
    }
}

fn read_geometry(drv: &VirtioBlockDriver, features: BlkFeatures, queue_size: u16) -> Option<BlockGeometry> {
    let common = drv.common_cfg;
    let cfg = drv.device_cfg as *const BlkConfig;
    unsafe {
        let sectors = loop {
            let generation = read_volatile(addr_of!((*common).config_gen));
            let low = read_volatile(addr_of!((*cfg).capacity_low));
            let high = read_volatile(addr_of!((*cfg).capacity_high));
            if read_volatile(addr_of!((*common).config_gen)) == generation {
                break u64::from(high) << 32 | u64::from(low);
            }
        };

        let logical_block_size = if features.contains(BlkFeatures::BLK_SIZE) { read_volatile(addr_of!((*cfg).blk_size)) } else { SECTOR_SIZE };
        if !logical_block_size.is_power_of_two() || !(SECTOR_SIZE..=4096).contains(&logical_block_size) {
            return None;
        }

        let device_segments = if features.contains(BlkFeatures::SEG_MAX) { read_volatile(addr_of!((*cfg).seg_max)) } else { 1 };
        let max_segments = (device_segments as usize).min(usize::from(queue_size).saturating_sub(2));
        if max_segments == 0 { return None; }

        Some(BlockGeometry {
            sectors,
            logical_block_size,
            max_segments,
            read_only: features.contains(BlkFeatures::RO),
            can_flush: features.contains(BlkFeatures::FLUSH),
        })
    }
}

pub fn vq_setup(drv: &VirtioBlockDriver, q_idx: u16) -> Option<Virtqueue> {
    unsafe {
        let cfg = &mut *drv.common_cfg;
        let q_sel_ptr = addr_of_mut!(cfg.queue_select) as *mut u16;
        write_volatile(q_sel_ptr, q_idx);
        let q_size_ptr = addr_of_mut!(cfg.queue_size) as *mut u16;
        let q_size = read_volatile(q_size_ptr);
        if q_size == 0 {
            return None;
        }

        let desc_bytes = q_size as usize * 16;
        let av_bytes = 6 + (q_size as usize * 2);
        let used_bytes = 6 + (q_size as usize * 8);

        let desc_order = calculate_order(desc_bytes);
        let av_order = calculate_order(av_bytes);
        let used_order = calculate_order(used_bytes);

        let desc_phys = ALLOCATOR.alloc_order(desc_order)?;
        let av_phys = ALLOCATOR.alloc_order(av_order)?;
        let used_phys = ALLOCATOR.alloc_order(used_order)?;

        let direct_map_offset = *DIRECT_MAP_OFFSET;
        let desc_virt = (desc_phys + direct_map_offset) as *mut VqDescriptor;
        let av_virt_base = av_phys + direct_map_offset;
        let used_virt_base = used_phys + direct_map_offset;

        write_bytes(desc_virt as *mut u8, 0, (1 << desc_order) * 4096);
        write_bytes(av_virt_base as *mut u8, 0, (1 << av_order) * 4096);
        write_bytes(used_virt_base as *mut u8, 0, (1 << used_order) * 4096);

        // make a free list of descriptors
        for i in 0..(q_size - 1) {
            let desc_ptr = desc_virt.add(i as usize);
            let next_desc = VqDescriptor { addr: 0, len: 0, flags: 1, next: i + 1 };
            write_volatile(desc_ptr, next_desc);
        }

        // last descriptor needs to terminate chain with 0 flag and 0xffff next
        let last_desc_ptr = desc_virt.add((q_size - 1) as usize);
        let last_desc = VqDescriptor { addr: 0, len: 0, flags: 0, next: 0xFFFF };
        write_volatile(last_desc_ptr, last_desc);

        let av_flags = av_virt_base as *mut u16;
        let av_idx = (av_virt_base + 2) as *mut u16;
        let av_ring = (av_virt_base + 4) as *mut u16;
        let _used_event = (av_virt_base + 4 + (q_size as usize * 2)) as *mut u16;

        let available = VqAvailableRing { flags: av_flags, idx: av_idx, ring: av_ring, _used_event };

        let used_flags = used_virt_base as *mut u16;
        let used_idx = (used_virt_base + 2) as *mut u16;
        let used_ring = (used_virt_base + 4) as *mut VqUsedElem;
        let _avail_event = (used_virt_base + 4 + (q_size as usize * 8)) as *mut u16;

        let used = VqUsedRing { flags: used_flags, idx: used_idx, ring: used_ring, _avail_event };

        let queue_desc_ptr = addr_of_mut!(cfg.queue_desc) as *mut u64;
        let queue_driver_ptr = addr_of_mut!(cfg.queue_driver) as *mut u64;
        let queue_device_ptr = addr_of_mut!(cfg.queue_device) as *mut u64;

        write_volatile(queue_desc_ptr, desc_phys as u64);
        write_volatile(queue_driver_ptr, av_phys as u64);
        write_volatile(queue_device_ptr, used_phys as u64);

        // do not enable the queue here. the caller should enable the queue after any msi/x setup
        // so the device can be informed of msi-x table index prior to queue activation.
        let notify_off_ptr = addr_of_mut!(cfg.queue_notify_off) as *mut u16;
        let queue_notify_off = read_volatile(notify_off_ptr);

        let requests = (0..q_size).map(|_| None).collect();

        Some(Virtqueue {
            desc: desc_virt,
            available,
            used,
            desc_phys,
            av_phys,
            used_phys,
            desc_order,
            av_order,
            used_order,
            queue_size: q_size,
            free_head: 0,
            last_seen_used: 0,
            queue_notify_off,
            requests,
        })
    }
}

pub fn init_block_device() -> Option<VirtioBlockDevice> {
    unsafe {
        let drv = init_virtio()?;
        let cfg = &mut *drv.common_cfg;
        let status_ptr = addr_of_mut!(cfg.device_status) as *mut u8;

        perform_handshake(&drv);
        let features = negotiate_features(&drv);
        let num_queues = if features.contains(BlkFeatures::MQ) { read_volatile(addr_of!((*cfg).num_queues)) } else { 1 };

        let status = read_volatile(status_ptr);
        write_volatile(status_ptr, status | 8); // write FEATURES_OK
        if read_volatile(status_ptr) & 8 == 0 {
            return None; // device rejected the negotiated features
        }

        let cores = *NUM_CORES;
        let num_to_setup = cmp::min(num_queues as usize, cores);
        let mut queues = Vec::new();
        queues.try_reserve_exact(num_to_setup).ok()?;
        for i in 0..num_to_setup {
            let vq = vq_setup(&drv, i as u16)?;
            queues.push(VirtqueueState {
                vq: IrqTicketLock::new(vq),
                worker_tcb: AtomicPtr::new(core::ptr::null_mut()),
                has_interrupts: AtomicBool::new(false),
                awoken: AtomicBool::new(false),
            });
        }
        let queue_size = queues.iter().map(|state| state.vq.lock().queue_size).min()?;
        let geometry = read_geometry(&drv, features, queue_size)?;

        let msix = MsixTable::locate(drv.function);
        let mut vectors = Vec::new();
        match &msix {
            Some(msix) => {
                let command = Command(read_16(drv.function.addr, header::COMMAND));
                write_16(drv.function.addr, header::COMMAND, (command | Command::INTX_DISABLE).bits());
                msix.enable();
                write_volatile(addr_of_mut!((*cfg).config_msix_vector), VIRTIO_MSI_NO_VECTOR);
                for (i, state) in queues.iter().enumerate() {
                    if let Some(block) = bind_queue_vector(&drv, msix, i, state) {
                        state.has_interrupts.store(true, Ordering::Release);
                        vectors.push((i, block));
                    }
                }
            },
            None => klogln!(Warn, "VirtIO", "Block device {} has no MSI-X, polling", drv.function.addr),
        }

        for (i, state) in queues.iter().enumerate() {
            write_volatile(addr_of_mut!((*cfg).queue_select), i as u16);
            write_volatile(addr_of_mut!((*cfg).queue_enable), 1);

            let worker = spawn_kernel_thread(
                virtio_blk_worker_thread as *const () as usize,
                state as *const VirtqueueState as usize,
                ThreadPriority::HIGH,
                KERNEL_PROCESS.clone(),
            );
            state.worker_tcb.store(worker, Ordering::Release);
        }

        let status = read_volatile(status_ptr);
        write_volatile(status_ptr, status | 4); // DRIVER_OK

        klogln!(
            Info,
            "VirtIO",
            "Block device {}, MSI-X queues {}/{}, flush {}",
            drv.function.addr,
            vectors.len(),
            queues.len(),
            if geometry.can_flush { "supported" } else { "unsupported" }
        );

        Some(VirtioBlockDevice { driver: drv, queues, msix, vectors, geometry })
    }
}

impl Virtqueue {
    pub fn alloc_desc(&mut self) -> Result<usize, ()> {
        let brw_idx = self.free_head;
        if brw_idx == 0xFFFF {
            return Err(());
        };
        unsafe {
            let brw = self.desc.add(brw_idx as usize);
            self.free_head = (*brw).next;
            Ok(brw_idx as usize)
        }
    }

    pub fn free_desc(&mut self, idx: u16) {
        unsafe {
            let brw = self.desc.add(idx as usize);
            (*brw).next = self.free_head;
            self.free_head = idx;
        }
    }

    fn alloc_descs(&mut self, count: usize) -> Option<Vec<u16>> {
        let mut descs = Vec::with_capacity(count);
        for _ in 0..count {
            match self.alloc_desc() {
                Ok(desc) => descs.push(desc as u16),
                Err(()) => {
                    for &desc in descs.iter().rev() { self.free_desc(desc) };
                    return None;
                },
            }
        }
        Some(descs)
    }

    fn enqueue(&mut self, header: PhysBuffer, segments: Vec<Segment>, device_writes: bool) -> Result<BlockTransfer, BlockError> {
        let descs = self.alloc_descs(segments.len() + 2).ok_or(BlockError::Busy)?;
        let data_flags = if device_writes { DESC_WRITE } else { 0 };

        let buffers = iter::once((header.phys(), size_of::<VirtioBlkReqHeader>(), 0))
            .chain(segments.iter().map(|segment| (segment.phys(), segment.len(), data_flags)))
            .chain(iter::once((header.phys() + STATUS_OFFSET, 1, DESC_WRITE)));

        for (index, (addr, len, flags)) in buffers.enumerate() {
            let next = descs.get(index + 1).copied();
            let desc = VqDescriptor {
                addr: addr as u64,
                len: len as u32,
                flags: flags | if next.is_some() { DESC_NEXT } else { 0 },
                next: next.unwrap_or(0xFFFF),
            };
            unsafe { write_volatile(self.desc.add(descs[index] as usize), desc) };
        }

        let head = descs[0];
        let completion = BlockCompletion::new();
        self.requests[head as usize] = Some(BlockRequest { descs, header, segments, completion: completion.clone() });

        unsafe {
            let idx = read_volatile(self.available.idx);
            write_volatile(self.available.ring.add(idx as usize % self.queue_size as usize), head);
            fence(Ordering::Release);
            write_volatile(self.available.idx, idx.wrapping_add(1));
        }
        Ok(BlockTransfer::new(completion))
    }

    fn retire(&mut self, head: usize) -> Option<BlockRequest> {
        let request = self.requests.get_mut(head)?.take()?;
        for &desc in &request.descs {
            self.free_desc(desc);
        }
        Some(request)
    }
}

impl BlockRequest {
    fn finish(self) {
        let Self { header, segments, completion, .. } = self;
        let status = unsafe { read_volatile((header.virt() + STATUS_OFFSET) as *const u8) };

        #[cfg(feature = "diagnostics")]
        let status = if !segments.is_empty() {
            status
        } else if DIAGNOSTIC_FAIL_FLUSH.swap(false, Ordering::SeqCst) {
            1
        } else {
            if status == 0 {
                DIAGNOSTIC_FLUSH_COUNT.fetch_add(1, Ordering::SeqCst);
            }
            status
        };

        drop(segments);
        completion.finish(match status {
            0 => Ok(()),
            2 => Err(BlockError::Unsupported),
            _ => Err(BlockError::Io),
        });
    }
}

#[cfg(feature = "diagnostics")]
pub(crate) static DIAGNOSTIC_FLUSH_COUNT: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);

#[cfg(feature = "diagnostics")]
pub(crate) static DIAGNOSTIC_FAIL_FLUSH: AtomicBool = AtomicBool::new(false);

pub const VIRTIO_BLK_T_IN: u32 = 0; // READ
pub const VIRTIO_BLK_T_OUT: u32 = 1; // WRITE
pub const VIRTIO_BLK_T_FLUSH: u32 = 4; // FLUSH
const DESC_NEXT: u16 = 1;
const DESC_WRITE: u16 = 2;
const STATUS_OFFSET: usize = 512;


#[repr(C, packed)]
pub struct VirtioBlkReqHeader {
    pub req_type: u32,
    pub reserved: u32,
    pub sector: u64,
}

impl AsyncBlockDevice for VirtioBlockDevice {
    fn geometry(&self) -> BlockGeometry { self.geometry }

    fn submit(&self, op: BlockOp) -> BlockTransfer { self.try_submit(op).unwrap_or_else(BlockTransfer::failed) }
}

unsafe impl Send for VirtioBlockDevice {}
unsafe impl Sync for VirtioBlockDevice {}

impl VirtioBlockDevice {
    fn try_submit(&self, op: BlockOp) -> Result<BlockTransfer, BlockError> {
        self.geometry.check(&op)?;
        let (req_type, sector, segments) = match op {
            BlockOp::Read { sector, segments } => (VIRTIO_BLK_T_IN, sector, segments),
            BlockOp::Write { sector, segments } => (VIRTIO_BLK_T_OUT, sector, segments),
            BlockOp::Flush => (VIRTIO_BLK_T_FLUSH, 0, Vec::new()),
        };

        let header = PhysBuffer::new().ok_or(BlockError::OutOfMemory)?;
        unsafe {
            write_volatile(header.virt() as *mut VirtioBlkReqHeader, VirtioBlkReqHeader { req_type, reserved: 0, sector });
            write_volatile((header.virt() + STATUS_OFFSET) as *mut u8, 0xff);
        }

        let queue = current_core_id() % self.queues.len();
        let mut vq = self.queues[queue].vq.lock();
        let transfer = vq.enqueue(header, segments, req_type == VIRTIO_BLK_T_IN)?;

        let doorbell_offset = vq.queue_notify_off as usize * self.driver.notify_off_multiplier as usize;
        let doorbell = (self.driver.notify_base as usize + doorbell_offset) as *mut u16;
        fence(Ordering::SeqCst);
        unsafe { write_volatile(doorbell, queue as u16) };
        Ok(transfer)
    }
}

/// irq top half
pub extern "C" fn virtio_blk_irq_handler(arg: usize) {
    let vq_state = unsafe { &*(arg as *const VirtqueueState) };
    vq_state.awoken.store(true, Ordering::Release);
    let tcb = vq_state.worker_tcb.load(Ordering::Acquire);
    if !tcb.is_null() {
        wake_thread(tcb);
    };
}

pub extern "C" fn virtio_blk_worker_thread(arg: usize) -> ! {
    let vq_state = arg as *mut VirtqueueState;
    unsafe {
        let mut last_seen = {
            let vq = (*vq_state).vq.lock();
            vq.last_seen_used
        };

        loop {
            let (current_used, queue_size, used_ring_ptr) = {
                let vq = (*vq_state).vq.lock();
                (read_volatile(vq.used.idx), vq.queue_size as usize, vq.used.ring)
            };

            if current_used != last_seen {
                while last_seen != current_used {
                    let slot = (last_seen as usize) % (queue_size as usize);
                    let elem_ptr = used_ring_ptr.add(slot);
                    let desc_id = read_volatile(addr_of!((*elem_ptr).id)) as usize;
                    let request = (*vq_state).vq.lock().retire(desc_id);
                    if let Some(request) = request { request.finish() };
                    last_seen = last_seen.wrapping_add(1);
                }

                // persist last_seen back to virtqueue so new transfers start from correct base
                {
                    let mut vq = (*vq_state).vq.lock();
                    vq.last_seen_used = last_seen;
                }

                continue; // re-loop to check for more completions
            }

            if (*vq_state).has_interrupts.load(Ordering::Acquire) {
                let int_state = interrupts_enabled();
                disable_interrupts();

                let recheck = {
                    let vq = (*vq_state).vq.lock();
                    if !vq.available._used_event.is_null() {
                        write_volatile(vq.available._used_event, last_seen);
                    }
                    fence(Ordering::SeqCst);
                    read_volatile(vq.used.idx) != last_seen
                };

                if !recheck {
                    let current_thread = current_core_mut().scheduler.get_current_thread();
                    (*current_thread).transition(ThreadState::Running, ThreadState::Blocked).expect("virtio worker was not running");

                    if !cancel_block_if_awoken(&*current_thread, &(*vq_state).awoken) {
                        current_core_mut().scheduler.schedule(crate::sched::scheduler::ScheduleReason::Blocked);
                    }
                }

                (*vq_state).awoken.store(false, Ordering::Release);

                if int_state {
                    enable_interrupts();
                }
            } else {
                time::sleep(1_000_000);
            }
        }
    }
}

#[cfg(feature = "diagnostics")]
mod tests;

#[cfg(feature = "diagnostics")]
pub(crate) fn run_diagnostic_tests() { tests::run(); }
