use std::ptr::{
    addr_of,
    addr_of_mut,
    read_volatile,
    write_volatile,
};
use std::iter;
use std::sync::atomic::{
    Ordering,
    fence,
};

use vdriver::dma::DmaRegion;
use vespertine_abi::{
    BLOCK_SEGMENTS, BlockFlags, BlockQueueConfig, BlockReply, BlockRequest, BlockRequestKind, BlockStatus, DmaDirection, InterruptAffinity,
};
use vespertine_hw::blockdev::virtio::*;
use vstd::interrupt::Interrupt;
use vstd::{
    Error,
    StdResult,
};

use crate::mmio::VirtioBlockDriver;

const SECTOR_SIZE: u32 = 512;
const HEADER_STRIDE: usize = 32;
const STATUS_OFFSET: usize = 16;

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

pub fn perform_handshake(drv: &VirtioBlockDriver) {
    unsafe {
        let cfg = &mut *drv.common_cfg;
        let status_ptr = addr_of_mut!(cfg.device_status) as *mut u8;
        write_volatile(status_ptr, 0);
        while read_volatile(status_ptr) != 0 {
            std::hint::spin_loop();
        }
        let mut scratch = read_volatile(status_ptr);
        write_volatile(status_ptr, scratch | 1); // acknowledgement
        scratch = read_volatile(status_ptr);
        write_volatile(status_ptr, scratch | 2); // driver
    }
}

pub fn read_geometry(drv: &VirtioBlockDriver, features: BlkFeatures, queue_size: u16) -> Option<BlockQueueConfig> {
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
        let max_segments = device_segments.min(BLOCK_SEGMENTS as u32).min(u32::from(queue_size).saturating_sub(2));
        if max_segments == 0 {
            return None;
        }

        let mut flags = BlockFlags::new();
        if features.contains(BlkFeatures::RO) {
            flags = flags.union(BlockFlags::READ_ONLY);
        }
        if features.contains(BlkFeatures::FLUSH) {
            flags = flags.union(BlockFlags::FLUSH);
        }
        Some(BlockQueueConfig { sectors, logical_block_size, max_segments, depth: u32::from(queue_size), flags, unit: 0, reserved: 0, })
    }
}

struct ActiveRequest {
    id: u64,
    descs: Vec<u16>,
}

pub struct Virtqueue {
    desc: *mut VqDescriptor,
    available: VqAvailableRing,
    used: VqUsedRing,
    doorbell: *mut u16,

    headers: DmaRegion,
    headers_phys: u64,
    _rings: [DmaRegion; 3],

    index: u16,
    pub queue_size: u16,
    free_head: u16,
    last_seen_used: u16,

    requests: Vec<Option<ActiveRequest>>,
}

unsafe impl Send for Virtqueue {}

fn ring(drv: &VirtioBlockDriver, bytes: usize) -> StdResult<(DmaRegion, u64)> {
    let region = DmaRegion::contiguous(&drv.device, bytes, DmaDirection::Bidirectional)?;
    let phys = region.device_addr(0, bytes).ok_or_else(|| Error::io("ring memory is not contiguous".into()))?;
    Ok((region, phys))
}

/// leaves the queue disabled: its interrupt vector has to be set first
pub fn vq_setup(drv: &VirtioBlockDriver, q_idx: u16) -> StdResult<Virtqueue> {
    unsafe {
        let cfg = drv.common_cfg;
        write_volatile(addr_of_mut!((*cfg).queue_select), q_idx);
        let q_size = read_volatile(addr_of!((*cfg).queue_size));
        if q_size == 0 {
            return Err(Error::io(format!("queue {q_idx} does not exist")));
        }
        let entries = usize::from(q_size);

        let (desc_region, desc_phys) = ring(drv, entries * 16)?;
        let (av_region, av_phys) = ring(drv, 6 + entries * 2)?;
        let (used_region, used_phys) = ring(drv, 6 + entries * 8)?;
        let (headers, headers_phys) = ring(drv, entries * HEADER_STRIDE)?;

        let desc_virt = desc_region.as_ptr() as *mut VqDescriptor;
        let av_virt_base = av_region.as_ptr();
        let used_virt_base = used_region.as_ptr();

        // make a free list of descriptors
        for i in 0..(q_size - 1) {
            write_volatile(desc_virt.add(usize::from(i)), VqDescriptor { addr: 0, len: 0, flags: DESC_NEXT, next: i + 1 });
        }
        write_volatile(desc_virt.add(entries - 1), VqDescriptor { addr: 0, len: 0, flags: 0, next: 0xFFFF });

        let available = VqAvailableRing {
            flags: av_virt_base as *mut u16,
            idx: av_virt_base.add(2) as *mut u16,
            ring: av_virt_base.add(4) as *mut u16,
            _used_event: av_virt_base.add(4 + entries * 2) as *mut u16,
        };
        let used = VqUsedRing {
            flags: used_virt_base as *mut u16,
            idx: used_virt_base.add(2) as *mut u16,
            ring: used_virt_base.add(4) as *mut VqUsedElem,
            _avail_event: used_virt_base.add(4 + entries * 8) as *mut u16,
        };

        write_volatile(addr_of_mut!((*cfg).queue_desc), desc_phys);
        write_volatile(addr_of_mut!((*cfg).queue_driver), av_phys);
        write_volatile(addr_of_mut!((*cfg).queue_device), used_phys);

        let queue_notify_off = read_volatile(addr_of!((*cfg).queue_notify_off));
        let doorbell = drv.notify_base.add(usize::from(queue_notify_off) * drv.notify_off_multiplier as usize) as *mut u16;

        Ok(Virtqueue {
            desc: desc_virt,
            available,
            used,
            doorbell,
            headers,
            headers_phys,
            _rings: [desc_region, av_region, used_region],
            index: q_idx,
            queue_size: q_size,
            free_head: 0,
            last_seen_used: 0,
            requests: (0..q_size).map(|_| None).collect(),
        })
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

    /// false when there are not enough free descriptors
    pub fn enqueue(&mut self, request: &BlockRequest) -> bool {
        let segments = &request.segments[..request.segment_count as usize];
        let Some(descs) = self.alloc_descs(segments.len() + 2) else { return false };
        let head = descs[0];

        let (req_type, data_flags) = match request.kind {
            BlockRequestKind::Read => (VIRTIO_BLK_T_IN, DESC_WRITE),
            BlockRequestKind::Write => (VIRTIO_BLK_T_OUT, 0),
            BlockRequestKind::Flush => (VIRTIO_BLK_T_FLUSH, 0),
        };
        let header_offset = usize::from(head) * HEADER_STRIDE;
        let header_phys = self.headers_phys + header_offset as u64;
        unsafe {
            let header = self.headers.as_ptr().add(header_offset);
            write_volatile(header as *mut VirtioBlkReqHeader, VirtioBlkReqHeader { req_type, reserved: 0, sector: request.sector });
            write_volatile(header.add(STATUS_OFFSET), 0xff);
        }

        let buffers = iter::once((header_phys, size_of::<VirtioBlkReqHeader>() as u32, 0))
            .chain(segments.iter().map(|segment| (segment.address, segment.len as u32, data_flags)))
            .chain(iter::once((header_phys + STATUS_OFFSET as u64, 1, DESC_WRITE)));

        for (index, (addr, len, flags)) in buffers.enumerate() {
            let next = descs.get(index + 1).copied();
            let desc = VqDescriptor {
                addr,
                len,
                flags: flags | if next.is_some() { DESC_NEXT } else { 0 },
                next: next.unwrap_or(0xFFFF),
            };
            unsafe { write_volatile(self.desc.add(usize::from(descs[index])), desc) };
        }

        self.requests[usize::from(head)] = Some(ActiveRequest { id: request.id, descs });

        unsafe {
            let idx = read_volatile(self.available.idx);
            write_volatile(self.available.ring.add(usize::from(idx % self.queue_size)), head);
            fence(Ordering::Release);
            write_volatile(self.available.idx, idx.wrapping_add(1));
        }
        true
    }

    pub fn kick(&self) {
        fence(Ordering::SeqCst);
        unsafe { write_volatile(self.doorbell, self.index) };
    }

    pub fn reap(&mut self, replies: &mut Vec<BlockReply>) -> StdResult<()> {
        let current_used = unsafe { read_volatile(self.used.idx) };
        fence(Ordering::Acquire);

        while self.last_seen_used != current_used {
            let slot = usize::from(self.last_seen_used % self.queue_size);
            let head = unsafe { read_volatile(addr_of!((*self.used.ring.add(slot)).id)) } as usize;
            let request = self
                .requests
                .get_mut(head)
                .and_then(Option::take)
                .ok_or_else(|| Error::io(format!("device completed idle descriptor {head}")))?;

            let status = unsafe { read_volatile(self.headers.as_ptr().add(head * HEADER_STRIDE + STATUS_OFFSET)) };
            for &desc in &request.descs {
                self.free_desc(desc);
            }
            replies.push(BlockReply {
                id: request.id,
                status: match status {
                    0 => BlockStatus::Ok,
                    2 => BlockStatus::Unsupported,
                    _ => BlockStatus::Io,
                },
                reserved: 0,
            });
            self.last_seen_used = self.last_seen_used.wrapping_add(1);
        }
        Ok(())
    }

    /// asks for an interrupt on the next completion. false if one already arrived
    pub fn arm(&self) -> bool {
        unsafe {
            write_volatile(self.available._used_event, self.last_seen_used);
            fence(Ordering::SeqCst);
            read_volatile(self.used.idx) == self.last_seen_used
        }
    }
}

pub fn bind_queue_vector(drv: &VirtioBlockDriver, i: usize, cores: usize) -> StdResult<Interrupt> {
    let device = &drv.device;
    // fall back if core fails
    let interrupt = device
        .create_interrupt(i as u32, InterruptAffinity::Core((i % cores) as u32))
        .or_else(|_| device.create_interrupt(i as u32, InterruptAffinity::Any))?;

    let cfg = drv.common_cfg;
    unsafe {
        write_volatile(addr_of_mut!((*cfg).queue_select), i as u16);
        write_volatile(addr_of_mut!((*cfg).queue_msix_vector), i as u16);
        // the device reports NO_VECTOR if it couldn't take the mapping
        if read_volatile(addr_of!((*cfg).queue_msix_vector)) != i as u16 {
            return Err(Error::io(format!("device refused the vector for queue {i}")));
        }
        write_volatile(addr_of_mut!((*cfg).queue_enable), 1);
    }
    Ok(interrupt)
}
