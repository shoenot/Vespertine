use crate::define_bitflags;

pub static VESPER_MAGIC: u32 = 0xc001ca75; // cool cats

#[repr(C, align(8))]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PacketHeader {
    pub magic: u32,
    pub version: u16,
    pub packet_flags: PacketFlags,
    pub packet_type: u32,
    pub payload_len: u32,
    pub reserved: u32, // padding to make header 24 bytes
}

impl Default for PacketHeader {
    fn default() -> Self {
        Self {
            magic: VESPER_MAGIC,
            version: 1,
            packet_flags: PacketFlags(0),
            packet_type: PacketType::Error as u32,
            payload_len: 0,
            reserved: 0,
        }
    }
}

#[repr(C)]
pub enum PacketType {
    Error = 0,
    DirEntry = 1,
    ProcessInfo = 2,
    MemoryInfo = 3,
    HandleInfo = 4,
    SystemLog = 5,

    // OS Default App packet types:
    Termios = 201,
    TermSize = 202,
    TermCommand = 203,
    TermCursorPos = 204,

    // Shell types:
    Value = 1000,
    RecordSchema = 1001,
    RecordPresentation = 1002,
    StreamEnd = 1003,
    ShellError = 1004,
    StreamIntent = 1005,
}

define_bitflags! {
    pub struct PacketFlags(u16) {
        // packet is a single, complete buffer.
        IS_BUFFER     = 1 << 0;
        // packet is one item in a stream of packet.
        IS_STREAM     = 1 << 1;
        // there are more packets coming after this one.
        HAS_NEXT      = 1 << 2;
        // the payload contains a 'count' field at the start.
        HAS_COUNT     = 1 << 3;
    }
}

#[repr(C)]
pub struct AbiDirEntry {
    pub entry_type: u8,
    pub name_len: u8,
    pub name: [u8; 254],
}

#[repr(C)]
pub enum DirEntryType {
    Unknown = 0,
    Directory = 1,
    File = 2,
    Object = 3,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct BrokerRequest {
    pub tag: usize,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct BrokerResponse {
    pub handle: usize,
}

pub const SYSINFO_SNAPSHOT_SIZE: usize = 360;
const _: () = assert!(size_of::<SysInfoSnapshot>() == SYSINFO_SNAPSHOT_SIZE);

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct SysInfoSnapshot {
    pub abi_version: u32,
    pub struct_size: u32,

    pub online_logical_cpus: u32,
    pub kernel_name_len: u32,
    pub kernel_version_len: u32,
    pub kernel_commit_len: u32,
    pub architecture_len: u32,
    pub cpu_model_len: u32,

    pub uptime_ns: u64,
    pub managed_memory_bytes: u64,
    pub free_memory_bytes: u64,

    pub kernel_name: [u8; 32],
    pub kernel_version: [u8; 64],
    pub kernel_commit: [u8; 64],
    pub architecture: [u8; 16],
    pub cpu_model: [u8; 128],
}

impl SysInfoSnapshot {
    pub const fn zeroed() -> Self {
        SysInfoSnapshot {
            abi_version: 0,
            struct_size: 0,

            online_logical_cpus: 0,
            kernel_name_len: 0,
            kernel_version_len: 0,
            kernel_commit_len: 0,
            architecture_len: 0,
            cpu_model_len: 0,

            uptime_ns: 0,
            managed_memory_bytes: 0,
            free_memory_bytes: 0,

            kernel_name: [0; 32],
            kernel_version: [0; 64],
            kernel_commit: [0; 64],
            architecture: [0; 16],
            cpu_model: [0; 128],
        }
    }
}
