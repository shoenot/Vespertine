use alloc::format;
use vdriver::{dma::DmaRegion, mmio::Mmio};
use vespertine_abi::DmaDirection;
use vstd::{Error, StdResult, device::Device};

use crate::{desc::{BUFFER_LEN, DESC_LEN, RING_LEN, RxDesc, RxStatus}, regs::*};

pub struct RxRing {
    /// contiguous, bidirectional
    ring: DmaRegion,
    /// scattered, from device only
    buffers: DmaRegion,
    /// next slot
    next: usize,
}

impl RxRing {
    pub fn new(device: &Device) -> StdResult<Self> {
        let ring = DmaRegion::contiguous(device, RING_LEN * 16, DmaDirection::Bidirectional)?;
        let buffers = DmaRegion::scattered(device, RING_LEN * BUFFER_LEN, DmaDirection::FromDevice)?;
        for i in 0..RING_LEN {
            let addr = buffers.device_addr(i * BUFFER_LEN, BUFFER_LEN)
                .ok_or_else(|| Error::io(format!("RX buffer {i} has no device address")))?;
            ring.write(i * 16, RxDesc { addr, length: 0, checksum: 0, status: 0, errors: 0, special: 0 });
        }
        Ok(RxRing { ring, buffers, next: 0 })
    }

    pub fn program(&self, mmio: &Mmio) -> StdResult<()> {
        let len = RING_LEN * DESC_LEN;
        let base = self.ring.device_addr(0, len).ok_or_else(|| Error::io("RX ring has no device address".into()))?;

        mmio.write(RDBAL, base as u32);
        mmio.write(RDBAH, (base >> 32) as u32);
        mmio.write(RDLEN, len as u32);
        mmio.write(RDH, 0);
        mmio.write(RDT, (RING_LEN - 1) as u32);

        mmio.write(RDTR, 0);
        mmio.write(RADV, 0);
        mmio.write(RXCSUM, 0);
        Ok(())
    }

    pub fn poll(&mut self, mmio: &Mmio, mut deliver: impl FnMut(&[u8])) {
        let mut frame = [0u8; BUFFER_LEN];
        let mut cleaned = None;

        loop {
            let base = self.next * DESC_LEN;
            let status = RxStatus(self.ring.read::<u8>(base + RxDesc::STATUS));
            if !status.contains(RxStatus::DD) { break };
            let desc = self.ring.read::<RxDesc>(base);

            if status.contains(RxStatus::EOP) {
                let len = usize::from(desc.length).min(BUFFER_LEN);
                self.buffers.copy_out(self.next * BUFFER_LEN, &mut frame[..len]);
                deliver(&frame[..len]);
            }

            self.ring.write(base, RxDesc::empty(desc.addr));
            cleaned = Some(self.next);
            self.next = (self.next + 1) & (RING_LEN - 1);
        }

        if let Some(slot) = cleaned {
            mmio.write(RDT, slot as u32);
        }
    }
}
