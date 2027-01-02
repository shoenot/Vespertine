use vespertine_abi_derive::Wire;

#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Wire)]
pub enum View {
    Stat = 0,      // FileStat
    FsStats = 1,   // FsStats
    Process = 2,   // ProcInfo
    TaskGroup = 3, // TaskGroupInfo
    System = 4,    // SysInfoSnapshot
    Device = 5,    // DeviceInfo
    Disk = 6,      // DiskInfo
    Partition = 7, // PartitionInfo
}
