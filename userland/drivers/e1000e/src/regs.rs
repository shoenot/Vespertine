use vdriver::mmio::Reg;
use vespertine_abi::bitflags;

// control
pub const CTRL:     Reg<u32> = Reg::new(0x0000);
pub const STATUS:   Reg<u32> = Reg::new(0x0008);
pub const EECD:     Reg<u32> = Reg::new(0x0010);
pub const EERD:     Reg<u32> = Reg::new(0x0014);
pub const CTRL_EXT: Reg<u32> = Reg::new(0x0018);

// interrupts
pub const ICR:      Reg<u32> = Reg::new(0x00C0);
pub const ITR:      Reg<u32> = Reg::new(0x00C4);
pub const ICS:      Reg<u32> = Reg::new(0x00C8);
pub const IMS:      Reg<u32> = Reg::new(0x00D0);
pub const IMC:      Reg<u32> = Reg::new(0x00D8);

// rx
pub const RCTL:     Reg<u32> = Reg::new(0x0100);
pub const RDBAL:    Reg<u32> = Reg::new(0x2800);
pub const RDBAH:    Reg<u32> = Reg::new(0x2804);
pub const RDLEN:    Reg<u32> = Reg::new(0x2808);
pub const RDH:      Reg<u32> = Reg::new(0x2810);
pub const RDT:      Reg<u32> = Reg::new(0x2818);

// tx
pub const TCTL:     Reg<u32> = Reg::new(0x0400);
pub const TIPG:     Reg<u32> = Reg::new(0x0410);
pub const TDBAL:    Reg<u32> = Reg::new(0x3800);
pub const TDBAH:    Reg<u32> = Reg::new(0x3804);
pub const TDLEN:    Reg<u32> = Reg::new(0x3808);
pub const TDH:      Reg<u32> = Reg::new(0x3810);
pub const TDT:      Reg<u32> = Reg::new(0x3818);

// addr filters
pub const MTA:      Reg<u32> = Reg::new(0x5200);
pub const RAL:      Reg<u32> = Reg::new(0x5400);
pub const RAH:      Reg<u32> = Reg::new(0x5404);

// statistics (clear on read)
pub const MPC:      Reg<u32> = Reg::new(0x4010);
pub const GPRC:     Reg<u32> = Reg::new(0x4074);
pub const GPTC:     Reg<u32> = Reg::new(0x4080);

bitflags! {
    /// CTRL (0x0000)
    pub struct Ctrl: u32 {
        /// set link up
        const SLU = 1 << 6;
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
    }
}

bitflags! {
    /// EECD (0x0010)
    pub struct Eecd: u32 {
        /// nvm auto read done
        const AUTO_RD = 1 << 9;
    }
}

bitflags! {
    /// ICR (0x000C0)
    pub struct Interrupt: u32 {
        /// transmit descriptor written back
        const TXDW = 1 << 0;
        /// link status change
        const LSC = 1 << 2;
        /// receive descriptors running low
        const RXDMT0 = 1 << 4;
        /// receive overrun: frames dropped, no free descriptor
        const RXO = 1 << 6;
        /// receive timer: frames are ready
        const RXT0 = 1 << 7;
    }
}

bitflags! {
    /// RCTL (0x0100)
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
    /// TCTL (0x0400)
    pub struct Tctl: u32 {
        /// enable
        const EN = 1 << 1;
        /// pad short packets 
        const PSP = 1 << 3;
    }
}

// transmit control registers

/// TCTL collision threshold (bits 11:4)
pub const TCTL_CT: u32 = 0x0F << 4;
/// TCTL collision distance (bits 21:12), full duplex
pub const TCTL_COLD: u32 = 0x3F << 12;

/// TIPG for copper: IPGT 8, IPGR1 8, IPGR2 6
pub const TIPG_COPPER: u32 = 8 | (8 << 10) | (6 << 20);

/// RAH: the receive address is valid
pub const RAH_AV: u32 = 1 << 31;

#[derive(Debug, Clone, Copy)]
pub enum Speed {
    Mb10,
    Mb100,
    Mb1000,
}

/// STATUS bits 7:6
pub fn link_speed(status: u32) -> Speed {
    match (status >> 6) & 0b11 {
        0 => Speed::Mb10,
        1 => Speed::Mb100,
        _ => Speed::Mb1000,
    }
}
