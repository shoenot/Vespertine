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
pub const ITR:      Reg<u32> = Reg::new(0x00C4);    // min interrupt interval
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
pub const TIDV:     Reg<u32> = Reg::new(0x3820);
pub const TADV:     Reg<u32> = Reg::new(0x382C);
pub const TARC:     Reg<u32> = Reg::new(0x3840);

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

    const fn encode(self) -> u32 {
        match self {
            Speed::Mb10 => 0b00,
            Speed::Mb100 => 0b01,
            Speed::Mb1000 => 0b10,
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
    /// CTRL (0x0000, alias 0x0004)
    pub struct Ctrl: u32 {
        /// full duplex, only used when FRCDPLX is set
        const FD = 1 << 0;
        /// block new master requests, STATUS.GIO_MASTER_ENABLE clears once none are pending
        const GIO_MASTER_DISABLE = 1 << 2;
        /// reserved, set to 1b
        const RESERVED_3 = 1 << 3;
        /// auto-speed detection enable, must be 0b on the 82574
        const ASDE = 1 << 5;
        /// set link up, required for the MAC to see the PHY's link
        const SLU = 1 << 6;
        /// reserved, must be 0b (ILOS on older parts)
        const RESERVED_7 = 1 << 7;
        /// force speed from SPEED
        const FRCSPD = 1 << 11;
        /// force duplex from FD
        const FRCDPLX = 1 << 12;
        /// advertise D3cold wakeup capability, must be 1b
        const ADVD3WUC = 1 << 20;
        /// device reset, self-clearing, wait about 1 us before touching any register
        const RST = 1 << 26;
        /// receive flow control enable
        const RFCE = 1 << 27;
        /// transmit flow control enable
        const TFCE = 1 << 28;
        /// VLAN mode enable
        const VME = 1 << 30;
        /// hold the internal PHY in reset
        const PHY_RST = 1 << 31;
    }
}

impl Ctrl {
    /// SPEED, bits 9:8, only used when FRCSPD or CTRL_EXT.SPD_BYPS is set
    pub const fn speed(speed: Speed) -> Self { Self(speed.encode() << 8) }
}

bitflags! {
    /// GCR (0x5B00)
    pub struct Gcr: u32 {
        /// receive data write: no-snoop
        const RXD_NOSNOOP = 1 << 0;
        /// receive descriptor write: no-snoop
        const RXDSCW_NOSNOOP = 1 << 1;
        /// receive descriptor read: no-snoop
        const RXDSCR_NOSNOOP = 1 << 2;
        /// transmit data read: no-snoop
        const TXD_NOSNOOP = 1 << 3;
        /// transmit descriptor write: no-snoop
        const TXDSCW_NOSNOOP = 1 << 4;
        /// transmit descriptor read: no-snoop
        const TXDSCR_NOSNOOP = 1 << 5;
        /// reply timer always adds the L0s adjustment
        const RX_L0S_ADJUSTMENT = 1 << 9;
        /// keep the MSI-X PBA set on request deassertion
        const PBA_CL_DEAS = 1 << 20;
        /// reorder the error-reporting header log
        const HEADER_LOG_ORDER = 1 << 21;
        /// reserved, must be set to 1b by software during initialization
        const RESERVED_22 = 1 << 22;
        /// L0s entry latency is a quarter of L0s exit latency
        const L0S_ENTRY_LAT = 1 << 24;
        /// ASPM L1 active without L0s_rx correlation
        const L1_ACT_WITHOUT_L0S_RX = 1 << 27;
        /// disable running disparity errors in the PCIe decoders
        const GIO_DIS_RD_ERR = 1 << 28;
        /// force good PCIe L0s training
        const GIO_GOOD_L0S = 1 << 29;
        /// self-test passed
        const SELF_TEST_RESULT = 1 << 30;
        /// disable the PCIe completion timeout
        const DISABLE_TIMEOUT_MECHANISM = 1 << 31;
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
    /// RCTL (0x0100)
    pub struct Rctl: u32 {
        /// receiver enable
        const EN = 1 << 1;
        /// store bad packets
        const SBP = 1 << 2;
        /// unicast promiscuous
        const UPE = 1 << 3;
        /// multicast promiscuous
        const MPE = 1 << 4;
        /// long packet enable, frames up to 16384 bytes
        const LPE = 1 << 5;
        /// broadcast accept mode
        const BAM = 1 << 15;
        /// VLAN filter enable
        const VFE = 1 << 18;
        /// canonical form indicator enable
        const CFIEN = 1 << 19;
        /// canonical form indicator value
        const CFI = 1 << 20;
        /// discard pause frames
        const DPF = 1 << 22;
        /// pass MAC control frames
        const PMCF = 1 << 23;
        /// buffer size extension, BSIZE x16
        const BSEX = 1 << 25;
        /// strip ethernet CRC
        const SECRC = 1 << 26;
    }
}

impl Rctl {
    /// LBM, bits 7:6
    pub const LBM_NONE: Self = Self(0b00 << 6);
    pub const LBM_MAC: Self = Self(0b01 << 6);

    /// RDMTS, bits 9:8: RXDMT0 fires when free descriptors drop to this fraction of the ring
    pub const RDMTS_HALF: Self = Self(0b00 << 8);
    pub const RDMTS_QUARTER: Self = Self(0b01 << 8);
    pub const RDMTS_EIGHTH: Self = Self(0b10 << 8);

    /// DTYP, bits 11:10
    pub const DTYP_LEGACY: Self = Self(0b00 << 10);
    pub const DTYP_SPLIT: Self = Self(0b01 << 10);

    /// MO, bits 13:12: which destination address bits index the MTA
    pub const MO_47_36: Self = Self(0b00 << 12);
    pub const MO_46_35: Self = Self(0b01 << 12);
    pub const MO_45_34: Self = Self(0b10 << 12);
    pub const MO_43_32: Self = Self(0b11 << 12);

    /// BSIZE, bits 17:16; with BSEX set these become 16384 / 8192 / 4096
    pub const BSIZE_2048: Self = Self(0b00 << 16);
    pub const BSIZE_1024: Self = Self(0b01 << 16);
    pub const BSIZE_512: Self = Self(0b10 << 16);
    pub const BSIZE_256: Self = Self(0b11 << 16);

    /// FLXBUF, bits 30:27: flexible buffer size in KB, overrides BSIZE when nonzero
    pub const fn flxbuf(kb: u32) -> Self { Self((kb & 0xF) << 27) }
}

bitflags! {
    /// TCTL (0x0400), 10.2.6.1
    pub struct Tctl: u32 {
        /// transmitter enable
        const EN = 1 << 1;
        /// pad short packets to 64 bytes; needs descriptor length >= 17
        const PSP = 1 << 3;
        /// send one XOFF frame, self-clearing; never in half duplex
        const SWXOFF = 1 << 22;
        /// packet burst enable; must be 0b
        const PBE = 1 << 23;
        /// retransmit on late collision, half duplex
        const RTLC = 1 << 24;
        /// no retransmit on underrun
        const UNORTX = 1 << 25;
        /// up to four concurrent read requests; NVM-loaded; change only while TDH == TDT
        const MULR = 1 << 28;
    }
}

impl Tctl {
    /// CT (11:4) and COLD (21:12) together, for replacing both
    pub const CT_COLD_MASK: u32 = (0xFF << 4) | (0x3FF << 12);

    /// RRTHRESH, bits 30:29, in 16-byte lines
    pub const RRTHRESH_2: Self = Self(0b00 << 29);
    pub const RRTHRESH_4: Self = Self(0b01 << 29);
    pub const RRTHRESH_8: Self = Self(0b10 << 29);
    pub const RRTHRESH_NONE: Self = Self(0b11 << 29);

    /// TXDSCMT, bits 27:26
    pub const fn txdscmt(value: u32) -> Self { Self((value & 0b11) << 26) }

    /// CT = 15 (16 attempts) and COLD per 4.6.6: 63 full duplex, 511 half duplex
    pub const fn collision(duplex: Duplex) -> Self {
        let distance = match duplex { Duplex::Full => 0x3F, Duplex::Half => 0x1FF };
        Self((0x0F << 4) | (distance << 12))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tipg {
    pub ipgt: u16,
    pub ipgr1: u16,
    pub ipgr2: u16,
}

impl Tipg {
    pub const RECOMMENDED: Self = Self { ipgt: 8, ipgr1: 2, ipgr2: 10 };

    pub const fn bits(self) -> u32 {
        (self.ipgt as u32 & 0x3FF) | ((self.ipgr1 as u32 & 0x3FF) << 10) | ((self.ipgr2 as u32 & 0x3FF) << 20)
    }
}

bitflags! {
    pub struct Txdctl: u32 {
        /// reserved, must be set to 1b
        const RESERVED_22 = 1 << 22;
        /// thresholds in descriptors instead of cache lines
        const GRAN = 1 << 24;
    }
}

impl Txdctl {
    /// prefetch threshold, bits 5:0
    pub const fn pthresh(count: u32) -> Self { Self(count & 0x3F) }
    /// host threshold, bits 13:8; nonzero whenever PTHRESH is
    pub const fn hthresh(count: u32) -> Self { Self((count & 0x3F) << 8) }
    /// write-back threshold, bits 21:16
    pub const fn wthresh(count: u32) -> Self { Self((count & 0x3F) << 16) }
    /// low-threshold interrupt (TXD_LOW), bits 31:25
    pub const fn lwthresh(count: u32) -> Self { Self((count & 0x7F) << 25) }
}

bitflags! {
    pub struct Tarc: u32 {
        /// compensation mode
        const COMP = 1 << 7;
        /// queue enable, always set for queue 0
        const ENABLE = 1 << 10;
    }
}

impl Tarc {
    /// COUNT, bits 6:0, 0 is not allowed
    pub const fn count(packets: u32) -> Self { Self(packets & 0x7F) }

    /// RATIO, bits 9:8
    pub const RATIO_1: Self = Self(0b00 << 8);
    pub const RATIO_2: Self = Self(0b01 << 8);
    pub const RATIO_4: Self = Self(0b10 << 8);
    pub const RATIO_8: Self = Self(0b11 << 8);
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

// statistics
// every register resets on read and sticks at its maximum instead of wrapping.
// for 64 bit L/H pairs, reading H resets
pub const CRCERRS:  Reg<u32> = Reg::new(0x4000);
pub const ALGNERRC: Reg<u32> = Reg::new(0x4004);
pub const RXERRC:   Reg<u32> = Reg::new(0x400C);
pub const MPC:      Reg<u32> = Reg::new(0x4010);
pub const SCC:      Reg<u32> = Reg::new(0x4014);
pub const ECOL:     Reg<u32> = Reg::new(0x4018);
pub const MCC:      Reg<u32> = Reg::new(0x401C);
pub const LATECOL:  Reg<u32> = Reg::new(0x4020);
pub const COLC:     Reg<u32> = Reg::new(0x4028);
pub const DC:       Reg<u32> = Reg::new(0x4030);
pub const TNCRS:    Reg<u32> = Reg::new(0x4034);
pub const CEXTERR:  Reg<u32> = Reg::new(0x403C);
pub const RLEC:     Reg<u32> = Reg::new(0x4040);
pub const XONRXC:   Reg<u32> = Reg::new(0x4048);
pub const XONTXC:   Reg<u32> = Reg::new(0x404C);
pub const XOFFRXC:  Reg<u32> = Reg::new(0x4050);
pub const XOFFTXC:  Reg<u32> = Reg::new(0x4054);
pub const FCRUC:    Reg<u32> = Reg::new(0x4058);
pub const PRC64:    Reg<u32> = Reg::new(0x405C);
pub const PRC127:   Reg<u32> = Reg::new(0x4060);
pub const PRC255:   Reg<u32> = Reg::new(0x4064);
pub const PRC511:   Reg<u32> = Reg::new(0x4068);
pub const PRC1023:  Reg<u32> = Reg::new(0x406C);
pub const PRC1522:  Reg<u32> = Reg::new(0x4070);
pub const GPRC:     Reg<u32> = Reg::new(0x4074);
pub const BPRC:     Reg<u32> = Reg::new(0x4078);
pub const MPRC:     Reg<u32> = Reg::new(0x407C);
pub const GPTC:     Reg<u32> = Reg::new(0x4080);
pub const GORCL:    Reg<u32> = Reg::new(0x4088);
pub const GORCH:    Reg<u32> = Reg::new(0x408C);
pub const GOTCL:    Reg<u32> = Reg::new(0x4090);
pub const GOTCH:    Reg<u32> = Reg::new(0x4094);
pub const RNBC:     Reg<u32> = Reg::new(0x40A0);
pub const RUC:      Reg<u32> = Reg::new(0x40A4);
pub const RFC:      Reg<u32> = Reg::new(0x40A8);
pub const ROC:      Reg<u32> = Reg::new(0x40AC);
pub const RJC:      Reg<u32> = Reg::new(0x40B0);
pub const MNGPRC:   Reg<u32> = Reg::new(0x40B4);
pub const MPDC:     Reg<u32> = Reg::new(0x40B8);
pub const MNGPTC:   Reg<u32> = Reg::new(0x40BC);
pub const TORL:     Reg<u32> = Reg::new(0x40C0);
pub const TORH:     Reg<u32> = Reg::new(0x40C4);
pub const TOTL:     Reg<u32> = Reg::new(0x40C8);
pub const TOTH:     Reg<u32> = Reg::new(0x40CC);
pub const TPR:      Reg<u32> = Reg::new(0x40D0);
pub const TPT:      Reg<u32> = Reg::new(0x40D4);
pub const PTC64:    Reg<u32> = Reg::new(0x40D8);
pub const PTC127:   Reg<u32> = Reg::new(0x40DC);
pub const PTC255:   Reg<u32> = Reg::new(0x40E0);
pub const PTC511:   Reg<u32> = Reg::new(0x40E4);
pub const PTC1023:  Reg<u32> = Reg::new(0x40E8);
pub const PTC1522:  Reg<u32> = Reg::new(0x40EC);
pub const MPTC:     Reg<u32> = Reg::new(0x40F0);
pub const BPTC:     Reg<u32> = Reg::new(0x40F4);
pub const TSCTC:    Reg<u32> = Reg::new(0x40F8);
pub const TSCTFC:   Reg<u32> = Reg::new(0x40FC);
pub const IAC:      Reg<u32> = Reg::new(0x4100);
