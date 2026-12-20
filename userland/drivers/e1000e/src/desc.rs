use vespertine_abi::bitflags;

#[repr(C)]
#[derive(Debug, Clone)]
pub struct RxDesc {
    addr: u64,
    length: u16,
    checksum: u16,
    status: u8,
    errors: u8,
    special: u16,
}

#[repr(C)]
#[derive(Debug, Clone)]
pub struct TxDesc {
    addr: u64,
    length: u16,
    cso: u8,
    status: u8,
    css: u8,
    special: u16,
}


bitflags! {
    /// RxDesc.status
    pub struct RxStatus: u8 {
        /// descriptor done
        const DD = 1 << 0;
        /// end of packet, this buffer holds the frame's last byte
        const EOP = 1 << 1;
    }
}

bitflags! {
    /// TxDesc.cmd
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
    /// TxDesc.status
    pub struct TxStatus: u8 {
        /// descriptor done
        const DD = 1 << 0;
    }
}
