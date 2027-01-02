use crate::CapabilityID;

// tags for standard posix-like execution
pub const TAG_ARG_FILE_0: usize = 0x1000;
pub const TAG_ARG_FILE_1: usize = 0x1001;

pub const CAP_LOGGER: CapabilityID = CapabilityID(0x2000);
pub const CAP_PROCMAN: CapabilityID = CapabilityID(0x2002);
pub const CAP_FRAMEBUFFER: CapabilityID = CapabilityID(0x2005);
pub const CAP_LOG_READER: CapabilityID = CapabilityID(0x2006);
pub const CAP_SERIAL_WRITE: CapabilityID = CapabilityID(0x2007);
pub const CAP_SYSINFO: CapabilityID = CapabilityID(0x2009);
pub const CAP_READY: CapabilityID = CapabilityID(0x200b);
pub const CAP_NULL: CapabilityID = CapabilityID(0x200d);
pub const CAP_RANDOM: CapabilityID = CapabilityID(0x200e);
pub const CAP_BOOT_DEVICE_INVENTORY: CapabilityID = CapabilityID(0x2010);

pub const CAP_LAUNCHER_CONNECT: CapabilityID = CapabilityID(0x2100);
pub const CAP_VREG_CONNECT: CapabilityID = CapabilityID(0x2101);
pub const CAP_AUTH_CONNECT: CapabilityID = CapabilityID(0x2102);
pub const CAP_LINK_CONNECT: CapabilityID = CapabilityID(0x2103);
pub const CAP_NETWORK_CONNECT: CapabilityID = CapabilityID(0x2104);
pub const CAP_SPAWNER_CONNECT: CapabilityID = CapabilityID(0x2105);
pub const CAP_DISK_CONNECT: CapabilityID = CapabilityID(0x2106);
pub const CAP_VOLUME_CONNECT: CapabilityID = CapabilityID(0x2107);


pub const CAP_APP_TERM_REQUEST: CapabilityID = CapabilityID(0x3000);
pub const CAP_APP_TERM_REPLY: CapabilityID = CapabilityID(0x3001);
pub const CAP_TERM_CONNECT: CapabilityID = CapabilityID(0x3002);

pub const CAP_DRIVER_DEVICE: CapabilityID = CapabilityID(0x4000);
pub const CAP_DRIVER_SOURCE: CapabilityID = CapabilityID(0x4001);

pub const CAP_BOOT_FILES: CapabilityID = CapabilityID(0x8000);
pub const CAP_BOOT_MEMORY_MANAGER: CapabilityID = CapabilityID(0x8004);
pub const CAP_BOOT_FRAMEBUFFER: CapabilityID = CapabilityID(0x8005);
pub const CAP_BOOT_SERVICES_TREE: CapabilityID = CapabilityID(0x8006);
pub const CAP_BOOT_DEVICES_TREE: CapabilityID = CapabilityID(0x8007);
pub const CAP_BOOT_VOLUMES_TREE: CapabilityID = CapabilityID(0x8008);

pub const CAP_SERVICE_PUBLISH: CapabilityID = CapabilityID(0x9000);
pub const CAP_DEVICE_PUBLISH: CapabilityID = CapabilityID(0x9001);
pub const CAP_SERVICE_SERVE: CapabilityID = CapabilityID(0x9002);
pub const CAP_SERVICE_CONTROL: CapabilityID = CapabilityID(0x9003);
pub const CAP_DEVICE_CONTROL: CapabilityID = CapabilityID(0x9004);
pub const CAP_VOLUME_PUBLISH: CapabilityID = CapabilityID(0x9005);

/// Generic launch attachments. Higher tags include private image-replacement state.
pub fn is_attachment(tag: CapabilityID) -> bool { (0x1_0000..0x1_3000).contains(&tag.0) }
