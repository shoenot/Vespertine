use vespertine_abi_derive::Wire;

#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Wire)]
pub enum View {
    Stat = 0,      // FileStat
    FsStats = 1,   // FsStats
    Process = 2,   // ProcInfo
    TaskGroup = 3, // TaskGroupInfo
    DiskUsage = 4, // Volume disk usage
    System = 5,    // SysInfoSnapshot
    Device = 6,    // DeviceInfo
}
