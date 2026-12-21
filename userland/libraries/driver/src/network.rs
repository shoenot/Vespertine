
#[derive(Debug, Default, Clone, Copy)]
pub struct NetworkStats {
    pub rx_packets: u64,
    pub rx_bytes: u64,
    /// frames the hardware dropped because no descriptor was free
    pub rx_missed: u64,
    /// all damaged frames
    pub rx_errors: u64,
    pub rx_crc_errors: u64,
    /// runts, giants, and frames that spilled across descriptors
    pub rx_length_errors: u64,
    pub rx_multicast: u64,
    pub tx_packets: u64,
    pub tx_bytes: u64,
    /// frames the driver couldn't queue
    pub tx_dropped: u64,
    pub tx_errors: u64,
    pub collisions: u64,
}
