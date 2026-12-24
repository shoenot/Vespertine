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
    MAX_FRAME_LEN,
    MIN_FRAME_LEN,
    RING_LEN,
    TxDesc,
    TxStatus,
};
use crate::regs::{
    TDBAH,
    TDBAL,
    TDH,
    TDLEN,
    TDT,
    TIPG,
    TXDCTL,
    Tipg,
    Txdctl,
};
use crate::stats::SoftCounters;

pub struct TxRing {
    /// contiguous, bidirectional
    ring: DmaRegion,
    /// scattered, to device only
    buffers: DmaRegion,
    /// next slot that send fills
    tail: usize,
    /// oldest slot not yet reclaimed
    clean: usize,
    /// byte count queued in each slot
    lengths: [u16; RING_LEN],
}

impl TxRing {
    pub fn new(device: &Device) -> StdResult<Self> {
        let ring = DmaRegion::contiguous(device, RING_LEN * DESC_LEN, DmaDirection::Bidirectional)?;
        let buffers = DmaRegion::scattered(device, RING_LEN * BUFFER_LEN, DmaDirection::ToDevice)?;
        Ok(TxRing { ring, buffers, tail: 0, clean: 0, lengths: [0; RING_LEN] })
    }

    pub fn program(&self, mmio: &Mmio) -> StdResult<()> {
        let len = RING_LEN * DESC_LEN;
        let base = self.ring.device_addr(0, len).ok_or_else(|| Error::io("TX ring has no device address".into()))?;

        let txdctl = (Txdctl::GRAN | Txdctl::RESERVED_22 | Txdctl::wthresh(1)).bits();
        mmio.write(TXDCTL, txdctl);
        mmio.write(TIPG, Tipg::RECOMMENDED.bits());

        mmio.write(TDBAL, base as u32);
        mmio.write(TDBAH, (base >> 32) as u32);
        mmio.write(TDLEN, len as u32);
        mmio.write(TDH, 0);
        mmio.write(TDT, 0);
        Ok(())
    }

    pub fn reclaim(&mut self, stats: &mut SoftCounters) {
        while self.clean != self.tail {
            let status = TxStatus(self.ring.read::<u8>(self.clean * DESC_LEN + TxDesc::STATUS));
            if !status.contains(TxStatus::DD) {
                break;
            };
            stats.tx_packets += 1;
            stats.tx_bytes += self.lengths[self.clean] as u64;
            self.clean = (self.clean + 1) & (RING_LEN - 1);
        }
    }

    pub fn send(&mut self, mmio: &Mmio, stats: &mut SoftCounters, frame: &[u8]) -> StdResult<()> {
        if frame.len() < 14 || frame.len() > MAX_FRAME_LEN {
            stats.tx_dropped += 1;
            return Ok(());
        }
        // if ring is full
        if (self.tail + 1) & (RING_LEN - 1) == self.clean {
            stats.tx_dropped += 1;
            return Err(Error::io("TX ring full".into()));
        }

        let offset = self.tail * BUFFER_LEN;
        let len = if frame.len() < MIN_FRAME_LEN {
            let mut temp = [0u8; MIN_FRAME_LEN];
            temp[..frame.len()].copy_from_slice(frame);
            self.buffers.copy_in(offset, &temp);
            MIN_FRAME_LEN
        } else {
            self.buffers.copy_in(offset, &frame);
            frame.len()
        };

        let addr =
            self.buffers.device_addr(offset, len).ok_or_else(|| Error::io(format!("TX buffer {} has no device address", self.tail)))?;

        self.ring.write(self.tail * DESC_LEN, TxDesc::frame(addr, len as u16));
        self.lengths[self.tail] = len as u16;
        self.tail = (self.tail + 1) & (RING_LEN - 1);

        mmio.write(TDT, self.tail as u32);
        Ok(())
    }

    pub fn space(&mut self, stats: &mut SoftCounters) -> usize {
        self.reclaim(stats);
        (self.clean + RING_LEN - self.tail - 1) & (RING_LEN - 1)
    }
}
