use alloc::format;

use vdriver::dma::DmaRegion;
use vdriver::mmio::Mmio;
use vespertine_abi::DmaDirection;
use vstd::device::Device;
use vstd::{
    Error,
    StdResult,
};

use crate::desc::{
    BUFFER_LEN,
    DESC_LEN,
    RING_LEN,
    RxDesc,
    RxErrors,
    RxStatus,
};
use crate::regs::*;
use crate::stats::SoftCounters;

pub struct RxRing {
    /// contiguous, bidirectional
    ring: DmaRegion,
    /// scattered, from device only
    buffers: DmaRegion,
    /// next slot
    next: usize,
    /// inside a multi descriptor frame that's being dropped
    discarding: bool,
}

impl RxRing {
    pub fn new(device: &Device) -> StdResult<Self> {
        let ring = DmaRegion::contiguous(device, RING_LEN * DESC_LEN, DmaDirection::Bidirectional)?;
        let buffers = DmaRegion::scattered(device, RING_LEN * BUFFER_LEN, DmaDirection::FromDevice)?;
        for i in 0..RING_LEN {
            let addr =
                buffers.device_addr(i * BUFFER_LEN, BUFFER_LEN).ok_or_else(|| Error::io(format!("RX buffer {i} has no device address")))?;
            ring.write(i * DESC_LEN, RxDesc { addr, length: 0, checksum: 0, status: 0, errors: 0, special: 0 });
        }
        Ok(RxRing { ring, buffers, next: 0, discarding: false })
    }

    pub fn program(&self, mmio: &Mmio) -> StdResult<()> {
        let len = RING_LEN * DESC_LEN;
        let base = self.ring.device_addr(0, len).ok_or_else(|| Error::io("RX ring has no device address".into()))?;

        mmio.write(RDBAL, base as u32);
        mmio.write(RDBAH, (base >> 32) as u32);
        mmio.write(RDLEN, len as u32);
        mmio.write(RDH, 0);
        mmio.write(RDT, 0);

        mmio.write(RDTR, 0);
        mmio.write(RADV, 0);
        mmio.write(RXCSUM, 0);
        Ok(())
    }

    pub fn enable(&self, mmio: &Mmio) {
        let rctl =
            Rctl::EN | Rctl::BAM | Rctl::SECRC | Rctl::LBM_NONE | Rctl::RDMTS_HALF | Rctl::DTYP_LEGACY | Rctl::MO_47_36 | Rctl::BSIZE_2048;
        mmio.write(RCTL, rctl.bits());
        mmio.write(RDT, (RING_LEN - 1) as u32);
    }

    pub fn poll(
        &mut self,
        mmio: &Mmio,
        stats: &mut SoftCounters,
        mut limit: usize,
        mut deliver: impl FnMut(&[u8]) -> StdResult<()>,
    ) -> StdResult<()> {
        let mut frame = [0u8; BUFFER_LEN];
        let mut cleaned = None;
        let mut result = Ok(());

        loop {
            let base = self.next * DESC_LEN;
            let status = RxStatus(self.ring.read::<u8>(base + RxDesc::STATUS));
            if !status.contains(RxStatus::DD) {
                break;
            };
            let desc = self.ring.read::<RxDesc>(base);

            if !status.contains(RxStatus::EOP) {
                self.discarding = true;
            } else if self.discarding {
                self.discarding = false;
                stats.rx_length_errors += 1;
            } else if !(RxErrors(desc.errors) & RxErrors::FRAME).is_empty() {
                stats.rx_errors += 1;
            } else {
                if limit == 0 {
                    break;
                };
                limit -= 1;
                let len = usize::from(desc.length).min(BUFFER_LEN);
                self.buffers.copy_out(self.next * BUFFER_LEN, &mut frame[..len]);
                stats.rx_packets += 1;
                stats.rx_bytes += len as u64;
                result = deliver(&frame[..len]);
            }

            self.ring.write(base, RxDesc::empty(desc.addr));
            cleaned = Some(self.next);
            self.next = (self.next + 1) & (RING_LEN - 1);
            if result.is_err() {
                break;
            };
        }

        if let Some(slot) = cleaned {
            mmio.write(RDT, slot as u32);
        }
        result
    }
}
