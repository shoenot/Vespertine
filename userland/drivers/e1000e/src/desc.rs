use vdriver::dma::DmaValue;
use vespertine_abi::bitflags;

pub const RING_LEN: usize = 256;
/// bytes per packet buffer, matching RCTL.BSIZE = 00b
pub const BUFFER_LEN: usize = 2048;
/// bytes per descriptor, for both rings
pub const DESC_LEN: usize = 16;
/// largest frame send accepts: 1514 plus an in-band 802.1Q tag, without FCS (IFCS appends it)
pub const MAX_FRAME_LEN: usize = 1518;
/// shortest frame on the wire without FCS; send zero-pads up to this
pub const MIN_FRAME_LEN: usize = 60;

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct RxDesc {
    pub addr: u64,
    pub length: u16,
    pub checksum: u16,
    pub status: u8,
    pub errors: u8,
    pub special: u16,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct TxDesc {
    pub addr: u64,
    pub length: u16,
    pub cso: u8,
    pub cmd: u8,
    pub status: u8,
    pub css: u8,
    pub special: u16,
}

const _: () = assert!(size_of::<RxDesc>() == DESC_LEN);
const _: () = assert!(size_of::<TxDesc>() == DESC_LEN);

unsafe impl DmaValue for RxDesc {}
unsafe impl DmaValue for TxDesc {}

impl RxDesc {
    /// byte offset of status
    pub const STATUS: usize = core::mem::offset_of!(RxDesc, status);

    pub const fn empty(addr: u64) -> Self {
        Self { addr, length: 0, checksum: 0, status: 0, errors: 0, special: 0 }
    }
}

impl TxDesc {
    /// byte offset of status
    pub const STATUS: usize = core::mem::offset_of!(TxDesc, status);

    pub const fn frame(addr: u64, length: u16) -> Self {
        Self {
            addr,
            length,
            cso: 0,
            cmd: TxCmd::EOP.bits() | TxCmd::IFCS.bits() | TxCmd::RS.bits(),
            status: 0,
            css: 0,
            special: 0,
        }
    }
}

bitflags! {
    pub struct RxStatus: u8 {
        /// descriptor done
        const DD = 1 << 0;
        /// end of packet, this buffer holds the frame's last byte
        const EOP = 1 << 1;
    }
}

bitflags! {
    pub struct RxErrors: u8 {
        /// CRC or alignment error
        const CE = 1 << 0;
        /// symbol error
        const SE = 1 << 1;
        /// sequence error
        const SEQ = 1 << 2;
        /// carrier extension error
        const CXE = 1 << 4;
        /// TCP/UDP checksum error
        const TCPE = 1 << 5;
        /// IP checksum error
        const IPE = 1 << 6;
        /// RX data error
        const RXE = 1 << 7;
    }
}

impl RxErrors {
    /// frame itself is damaged
    pub const FRAME: Self = Self(Self::CE.0 | Self::SE.0 | Self::SEQ.0 | Self::CXE.0 | Self::RXE.0);
}

bitflags! {
    pub struct TxCmd: u8 {
        /// end of packet
        const EOP = 1 << 0;
        /// insert FCS. required with PSP padding, IC and VLE
        const IFCS = 1 << 1;
        /// insert checksum at CSO, from CSS
        const IC = 1 << 2;
        /// report status, write back DD
        const RS = 1 << 3;
        /// extended descriptor, 0b for legacy
        const DEXT = 1 << 5;
        /// insert the VLAN tag from special, needs CTRL.VME
        const VLE = 1 << 6;
        /// delay the interrupt by TIDV
        const IDE = 1 << 7;
    }
}

bitflags! {
    pub struct TxStatus: u8 {
        /// STA.DD: descriptor done, written by hardware when RS is set
        const DD = 1 << 0;
        /// ExtCMD.TS: timestamp the packet, written by software
        const TS = 1 << 4;
    }
}
