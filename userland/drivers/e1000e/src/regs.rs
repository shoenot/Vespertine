use core::fmt::{self, Display};

use vdriver::mmio::Reg;
use vespertine_abi::bitflags;

// control
pub const CTRL:     Reg<u32> = Reg::new(0x0000);
pub const STATUS:   Reg<u32> = Reg::new(0x0008);
pub const EEC:      Reg<u32> = Reg::new(0x0010);
pub const CTRL_EXT: Reg<u32> = Reg::new(0x0018);

// flow control 
pub const FCAL:     Reg<u32> = Reg::new(0x0028);
pub const FCAH:     Reg<u32> = Reg::new(0x002C);
pub const FCT:      Reg<u32> = Reg::new(0x0030);
pub const FCTTV:    Reg<u32> = Reg::new(0x0170);

// interrupts
pub const ICR:      Reg<u32> = Reg::new(0x00C0);
pub const IMS:      Reg<u32> = Reg::new(0x00D0);
pub const IMC:      Reg<u32> = Reg::new(0x00D8);

// rx
pub const RCTL:     Reg<u32> = Reg::new(0x0100);
pub const RDBAL:    Reg<u32> = Reg::new(0x2800);
pub const RDBAH:    Reg<u32> = Reg::new(0x2804);
pub const RDLEN:    Reg<u32> = Reg::new(0x2808);
pub const RDH:      Reg<u32> = Reg::new(0x2810);
pub const RDT:      Reg<u32> = Reg::new(0x2818);
pub const RDTR:     Reg<u32> = Reg::new(0x2820);
pub const RADV:     Reg<u32> = Reg::new(0x282C);
pub const RXCSUM:   Reg<u32> = Reg::new(0x5000);

// tx
pub const TCTL:     Reg<u32> = Reg::new(0x0400);
pub const TIPG:     Reg<u32> = Reg::new(0x0410);
pub const TDBAL:    Reg<u32> = Reg::new(0x3800);
pub const TDBAH:    Reg<u32> = Reg::new(0x3804);
pub const TDLEN:    Reg<u32> = Reg::new(0x3808);
pub const TDH:      Reg<u32> = Reg::new(0x3810);
pub const TDT:      Reg<u32> = Reg::new(0x3818);
pub const TXDCTL:   Reg<u32> = Reg::new(0x3828);

// address filters
/// multicast table entry i is MTA.at(i, 4)
pub const MTA:      Reg<u32> = Reg::new(0x5200);
pub const RAL:      Reg<u32> = Reg::new(0x5400);
pub const RAH:      Reg<u32> = Reg::new(0x5404);

pub const GCR:      Reg<u32> = Reg::new(0x5B00);

/// MTA is a 4096-bit multicast hash table with 128 32-bit registers
pub const MTA_ENTRIES: usize = 128;

/// link speed, STATUS bits 7:6
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Speed {
    Mb10,
    Mb100,
    Mb1000,
}

impl Speed {
    /// 00b = 10, 01b = 100, 10b and 11b = 1000
    const fn decode(field: u32) -> Self {
        match field & 0b11 {
            0 => Speed::Mb10,
            1 => Speed::Mb100,
            _ => Speed::Mb1000,
        }
    }
}

impl Display for Speed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Speed::Mb10 => write!(f, "10 Mb/s"),
            Speed::Mb100 => write!(f, "100 Mb/s"),
            Speed::Mb1000 => write!(f, "1000 Mb/s"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Duplex {
    Half,
    Full,
}

impl Display for Duplex {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Half => write!(f, "half duplex"),
            Self::Full => write!(f, "full duplex"),
        }
    }
}

bitflags! {
    /// CTRL (0x0000)
    pub struct Ctrl: u32 {
        /// master disable
        const GIO_MASTER_DISABLE = 1 << 2;
        /// auto speed detection enable
        const ASDE = 1 << 5;
        /// set link up
        const SLU = 1 << 6;
        /// invert loss of signal
        const ILOS = 1 << 7;
        /// force speed 
        const FRCSPD = 1 << 11;
        /// force duplex 
        const FRCDPLX = 1 << 12;
        /// device reset
        const RST = 1 << 26;
    }
}

bitflags! {
    /// STATUS (0x0008)
    pub struct Status: u32 {
        /// full duplex
        const FD = 1 << 0;
        /// link up
        const LU = 1 << 1;
        /// GIO master enable status
        const GIO_MASTER_ENABLE = 1 << 19;
    }
}

impl Status {
    pub const fn speed(self) -> Speed { Speed::decode(self.0 >> 6) }

    pub const fn duplex(self) -> Duplex {
        if self.contains(Status::FD) { Duplex::Full } else { Duplex::Half }
    }
}

bitflags! {
    /// EEC (0x0010)
    pub struct Eec: u32 {
        /// NVM auto read done
        const AUTO_RD = 1 << 9;
    }
}

bitflags! {
    /// CTRL_EXT (0x0018)
    pub struct CtrlExt: u32 {
        /// driver loaded
        const DRV_LOAD = 1 << 28;
    }
}

bitflags! {
    pub struct Cause: u32 {
        /// transmit descriptor written back
        const TXDW = 1 << 0;
        /// link status change
        const LSC = 1 << 2;
        /// receive descriptors down to half the ring free
        const RXDMT0 = 1 << 4;
        /// receive overrun, frames dropped
        const RXO = 1 << 6;
        /// receive timer, frames are ready
        const RXT0 = 1 << 7;
    }
}

bitflags! {
    pub struct Rctl: u32 {
        /// enable
        const EN = 1 << 1;
        /// broadcast accept mode
        const BAM = 1 << 15;
        /// strip ethernet crc from incoming packet
        const SECRC = 1 << 26;
    }
}

bitflags! {
    pub struct Tctl: u32 {
        /// enable
        const EN = 1 << 1;
        /// pad short packets to 64 bytes
        const PSP = 1 << 3;
    }
}

impl Tctl {
    pub const fn collision(duplex: Duplex) -> Self {
        let distance = match duplex { Duplex::Full => 0x3F, Duplex::Half => 0x1FF };
        Self((0x0F << 4) | (distance << 12))
    }
}

bitflags! {
    pub struct Txdctl: u32 {
        /// reserved, must be set to 1b
        const RESERVED_22 = 1 << 22;
        /// granularity
        const GRAN = 1 << 24;
    }
}

impl Txdctl {
    /// write-back threshold, bits 21:16
    pub const fn wthresh(count: u32) -> Self { Self((count & 0x3F) << 16) }
}

/// TIPG (0x0410): inter-packet gap, each field 10 bits
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tipg {
    pub ipgt: u16,
    pub ipgr1: u16,
    pub ipgr2: u16,
}

impl Tipg {
    pub const RECOMMENDED: Self = Self { ipgt: 8, ipgr1: 8, ipgr2: 6 };

    pub const fn bits(self) -> u32 {
        (self.ipgt as u32 & 0x3FF) | ((self.ipgr1 as u32 & 0x3FF) << 10) | ((self.ipgr2 as u32 & 0x3FF) << 20)
    }
}

bitflags! {
    pub struct Rah: u32 {
        /// address valid
        const AV = 1 << 31;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MacAddress(pub [u8; 6]);

impl fmt::Display for MacAddress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [a, b, c, d, e, g] = self.0;
        write!(f, "{a:02x}:{b:02x}:{c:02x}:{d:02x}:{e:02x}:{g:02x}")
    }
}

impl MacAddress {
    /// RAL holds bytes 0-3, RAH bits 15:0 hold bytes 4-5. None unless RAH.AV is set
    pub const fn from_receive_address(ral: u32, rah: Rah) -> Option<Self> {
        if !rah.contains(Rah::AV) {
            return None;
        }
        let low = ral.to_le_bytes();
        let high = rah.0.to_le_bytes();
        Some(Self([low[0], low[1], low[2], low[3], high[0], high[1]]))
    }
}
