pub const SYSINFO_SNAPSHOT_SIZE: usize = 376;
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
    pub total_root_bytes: u64,
    pub used_root_bytes: u64,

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
            total_root_bytes: 0,
            used_root_bytes: 0,

            kernel_name: [0; 32],
            kernel_version: [0; 64],
            kernel_commit: [0; 64],
            architecture: [0; 16],
            cpu_model: [0; 128],
        }
    }
}
