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
pub const CAP_BOOT_VOLUME: CapabilityID = CapabilityID(0x200a);
pub const CAP_READY: CapabilityID = CapabilityID(0x200b);
pub const CAP_SPAWN: CapabilityID = CapabilityID(0x200c);
pub const CAP_NULL: CapabilityID = CapabilityID(0x200d);
pub const CAP_RANDOM: CapabilityID = CapabilityID(0x200e);
pub const CAP_BOOT_VOLUME_INVENTORY: CapabilityID = CapabilityID(0x200f);

pub const CAP_LAUNCHER_CONNECT: CapabilityID = CapabilityID(0x2100);
pub const CAP_VREG_CONNECT: CapabilityID = CapabilityID(0x2101);
pub const CAP_AUTH_CONNECT: CapabilityID = CapabilityID(0x2102);

pub const CAP_APP_TERM_REQUEST: CapabilityID = CapabilityID(0x3000);
pub const CAP_APP_TERM_REPLY: CapabilityID = CapabilityID(0x3001);
pub const CAP_TERM_CONNECT: CapabilityID = CapabilityID(0x3002);

pub const CAP_BOOT_SYSINFO_BROKER: CapabilityID = CapabilityID(0x8003);
pub const CAP_BOOT_MEMORY_MANAGER: CapabilityID = CapabilityID(0x8004);
pub const CAP_BOOT_FRAMEBUFFER: CapabilityID = CapabilityID(0x8005);
pub const CAP_BOOT_SERVICES_TREE: CapabilityID = CapabilityID(0x8006);
pub const CAP_BOOT_DEVICES_TREE: CapabilityID = CapabilityID(0x8007);

pub const CAP_SERVICE_PUBLISH: CapabilityID = CapabilityID(0x9000);
pub const CAP_DEVICE_PUBLISH: CapabilityID = CapabilityID(0x9001);

/// fds a POSIX parent passes down: CAP_FD_BASE + (kind << 12) + fd
pub const CAP_FD_BASE: CapabilityID = CapabilityID(0x1_0000);
pub const CAP_FD_END: CapabilityID = CapabilityID(0x1_3000);
pub const FD_PLAIN: usize = 0;
pub const FD_PIPELINE_INPUT: usize = 1;
pub const FD_PIPELINE_OUTPUT: usize = 2;
