use vespertine_common::bitflags;

bitflags! {
    pub struct BlkFeatures: u64 {
        const BARRIER           = 1 << 0;
        const SIZE_MAX          = 1 << 1;
        const SEG_MAX           = 1 << 2;
        const GEOMETRY          = 1 << 4;
        const RO                = 1 << 5;
        const BLK_SIZE          = 1 << 6;
        const SCSI              = 1 << 7;
        const FLUSH             = 1 << 9;
        const TOPOLOGY          = 1 << 10;
        const CONFIG_WCE        = 1 << 11;
        const MQ                = 1 << 12;
        const DISCARD           = 1 << 13;
        const WRITE_ZEROES      = 1 << 14;
        const LIFETIME          = 1 << 15;
        const SECURE_ERASE      = 1 << 16;
        const ZONED             = 1 << 17;
        const NOTIFY_ON_EMPTY   = 1 << 24;
        const ANY_LAYOUT        = 1 << 27;
        const INDIRECT_DESC     = 1 << 28;
        const EVENT_IDX         = 1 << 29;
        const VERSION_1         = 1 << 32;
        const ACCESS_PLATFORM   = 1 << 33;
        const RING_PACKED       = 1 << 34;
        const IN_ORDER          = 1 << 35;
        const ORDER_PLATFORM    = 1 << 36;
        const SR_IOV            = 1 << 37;
        const NOTIFICATION_DATA = 1 << 38;
        const NOTIF_CONFIG_DATA = 1 << 39;
        const RING_RESET        = 1 << 40;
        const ADMIN_VQ          = 1 << 41;
    }
}

#[repr(C)]
pub struct BlkConfig {
    pub capacity_low: u32,
    pub capacity_high: u32,
    pub size_max: u32,
    pub seg_max: u32,
    pub cylinders: u16,
    pub heads: u8,
    pub sectors: u8,
    pub blk_size: u32,
    pub physical_block_exp: u8,
    pub alignment_offset: u8,
    pub min_io_size: u16,
    pub opt_io_size: u32,
    pub writeback: u8,
    pub unused0: u8,
    pub num_queues: u16,
    pub max_discard_sectors: u32,
    pub max_discard_seg: u32,
    pub discard_sector_alignment: u32,
    pub max_write_zeroes_sectors: u32,
    pub max_write_zeroes_seg: u32,
    pub write_zeroes_may_unmap: u8,
    pub unused1: [u8; 3],
    pub max_secure_erase_sectors: u32,
    pub max_secure_erase_seg: u32,
    pub secure_erase_sector_alignment: u32,
    pub zone_sectors: u32,
    pub max_open_zones: u32,
    pub max_active_zones: u32,
    pub max_append_sectors: u32,
    pub write_granularity: u32,
    pub zoned_model: u8,
    pub unused2: [u8; 3],
}
