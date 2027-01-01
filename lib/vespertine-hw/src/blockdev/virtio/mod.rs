use vespertine_common::bitflags;

pub const VIRTIO_BLK_T_IN: u32 = 0; // READ
pub const VIRTIO_BLK_T_OUT: u32 = 1; // WRITE
pub const VIRTIO_BLK_T_FLUSH: u32 = 4; // FLUSH
pub const VIRTIO_MSI_NO_VECTOR: u16 = 0xFFFF;
pub const DESC_NEXT: u16 = 1;
pub const DESC_WRITE: u16 = 2;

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

#[repr(C, packed)]
pub struct VqDescriptor {
    pub addr: u64,
    pub len: u32,
    pub flags: u16,
    pub next: u16,
}

#[repr(C, packed)]
#[derive(Debug)]
pub struct VqAvailableRing {
    pub flags: *mut u16,
    pub idx: *mut u16,
    pub ring: *mut u16,
    pub _used_event: *mut u16,
}

#[repr(C, packed)]
#[derive(Debug)]
pub struct VqUsedRing {
    pub flags: *mut u16,
    pub idx: *mut u16,
    pub ring: *mut VqUsedElem,
    pub _avail_event: *mut u16,
}

#[repr(C, packed)]
#[derive(Debug)]
pub struct VqUsedElem {
    pub id: u32,
    pub len: u32,
}

#[repr(C, packed)]
pub struct VirtioBlkReqHeader {
    pub req_type: u32,
    pub reserved: u32,
    pub sector: u64,
}

#[repr(C, packed)]
pub struct VirtioCommonCfg {
    pub dev_feature_select: u32,
    pub dev_feature: u32,
    pub driv_feature_select: u32,
    pub driv_feature: u32,
    pub config_msix_vector: u16,
    pub num_queues: u16,
    pub device_status: u8,
    pub config_gen: u8,
    pub queue_select: u16,
    pub queue_size: u16,
    pub queue_msix_vector: u16,
    pub queue_enable: u16,
    pub queue_notify_off: u16,
    pub queue_desc: u64,
    pub queue_driver: u64,
    pub queue_device: u64,
}
