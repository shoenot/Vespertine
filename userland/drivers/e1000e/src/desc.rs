use vdriver::dma::DmaValue;
use vespertine_abi::bitflags;

pub const RING_LEN: usize = 256;
/// bytes per packet buffer, matching RCTL.BSIZE = 00b
pub const BUFFER_LEN: usize = 2048;
/// bytes per descriptor, for both rings
pub const DESC_LEN: usize = 16;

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
    pub struct TxCmd: u8 {
        /// end of packet
        const EOP = 1 << 0;
        /// insert FCS (CRC)
        const IFCS = 1 << 1;
        /// report status
        const RS = 1 << 3;
    }
}

bitflags! {
    pub struct TxStatus: u8 {
        /// descriptor done
        const DD = 1 << 0;
    }
}
