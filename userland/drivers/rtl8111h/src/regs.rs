use vdriver::mmio::Reg;

/// Transmit configuration register
pub const TX_CONFIG: Reg<u32> = Reg::new(0x40);

/// Realtek chip identification
pub const XID_SHIFT: u32 = 20;
pub const XID_MASK: u32 = 0xfcf;

pub const RTL8111H_MASK: u32 = 0x7cf;
pub const RTL8111H_XID: u32 = 0x541;

pub const fn xid(tx_config: u32) -> u32 {
    (tx_config >> XID_SHIFT) & XID_MASK
}

pub const fn is_rtl8111h(xid: u32) -> bool {
    xid & RTL8111H_MASK == RTL8111H_XID
}
