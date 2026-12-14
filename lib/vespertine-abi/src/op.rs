use core::fmt::Debug;

use super::*;

#[repr(C)]
#[derive(Debug)]
pub enum LocalOp {
    CreateSocketPair,
    CreatePacketPipe,
    CreatePortal { capability: CapabilityID, max_rights: AccessRights },
    CreateEvent,
    GetMonotonicTime,
    GetRealTime { s_ptr: usize, ns_ptr: usize },
    Sleep { ns: usize },
    GetRandom { buffer_ptr: usize, len: usize },
    CreateTaskGroup,
}

#[repr(C)]
#[derive(Debug)]
pub enum SocketOp {
    TryRead { buffer_ptr: usize, len: usize },
    PublishPacket { kind: u16, flags: u16, display_ptr: usize, display_len: usize, payload_ptr: usize, payload_len: usize },
}

#[repr(C)]
#[derive(Debug)]
pub enum DirectoryOp {
    Link {
        name: usize,
        name_len: usize,
        handle_id: HandleID,
    },
    Unlink {
        name: usize,
        name_len: usize,
    },
    Lookup {
        name: usize,
        name_len: usize,
    },
    List {
        offset: usize,
        sink: HandleID,
        request_id: u32,
    },
    CreateFile {
        name: usize,
        name_len: usize,
    },
    CreateDir {
        name: usize,
        name_len: usize,
    },
    /// Resolves a path beneath the invoked directory. Relative paths start at start. The returned handle carries the requested rights.
    Resolve {
        start: HandleID,
        path_ptr: usize,
        path_len: usize,
        rights: AccessRights,
    },
    RemoveDir {
        name: usize,
        name_len: usize,
    },
    Rename {
        name: usize,
        name_len: usize,
        destination_parent: HandleID,
        destination_name: usize,
        destination_name_len: usize,
    },
    OpenTyped {
        start: HandleID,
        path_ptr: usize,
        path_len: usize,
        rights: AccessRights,
        expected: ObjectType,
    },
    OpenDirectory {
        start: HandleID,
        path_ptr: usize,
        path_len: usize,
        rights: AccessRights,
        descendant_rights: AccessRights,
    },
    OpenBeneath {
        path_ptr: usize,
        path_len: usize,
        rights: AccessRights,
        descendant_rights: AccessRights,
    },
    ExportTree {
        rights: AccessRights,
        descendant_rights: AccessRights,
    },
    EditPath {
        start: HandleID,
        path_ptr: usize,
        path_len: usize,
        edit: PathEdit,
    },
    RenamePath {
        start: HandleID,
        from_ptr: usize,
        from_len: usize,
        to_ptr: usize,
        to_len: usize,
    },
    ViewPath {
        buffer_ptr: usize,
        buffer_len: usize,
    },
    /// directory rights for dirs, rights + available optional otherwise
    OpenAny {
        start: HandleID,
        path_ptr: usize,
        path_len: usize,
        accept: u8,
        rights: AccessRights,
        optional: AccessRights,
        directory_rights: AccessRights,
        directory_descendants: AccessRights,
    },
}

#[repr(u8)]
#[derive(Debug, Clone, Copy)]
pub enum PathEdit {
    CreateFile,
    CreateDirectory,
    Unlink,
    RemoveDirectory,
}

// ext2 
pub const TIME_NOW: i64 = (1 << 30) - 1;
pub const TIME_OMIT: i64 = (1 << 30) - 2;

#[repr(C)]
#[derive(Debug)]
pub enum FileOp {
    /// For an open file description, usize::MAX uses and advances the current cursor. An explicit offset leaves the cursor unchanged.
    Read {
        offset: usize,
        buffer_ptr: usize,
        len: usize,
    },
    /// For an open file description, usize::MAX uses and advances the current cursor. An explicit offset leaves the cursor unchanged.
    Write {
        offset: usize,
        buffer_ptr: usize,
        len: usize,
    },
    Stat {
        stat_ptr: usize,
    },
    GetVmo,
    Seek {
        offset: i64,
        whence: u8,
    },
    Truncate {
        size: usize,
    },
    /// Copies the requested file range into private anonymous backing and returns a VMO handle.
    GetPrivateVmo {
        offset: usize,
        len: usize,
    },
    Sync,
    /// Queues a read into a VMO. The completion reports the byte count and status with the supplied cookie.
    SubmitReadAt {
        queue: HandleID,
        file_offset: usize,
        buffer: HandleID,
        buffer_offset: usize,
        len: usize,
        cookie: usize,
    },
    /// Queues a write from a VMO. Successful completion reports acceptance into the buffered write path. Use Sync to request writeback.
    SubmitWriteAt {
        queue: HandleID,
        file_offset: usize,
        buffer: HandleID,
        buffer_offset: usize,
        len: usize,
        cookie: usize,
    },
    ChangePermissions {
        new: u16,
    },
    ChangeOwner {
        new: UserID,
    },
    SetAppend {
        enabled: u8,
    },
    FilesystemStat {
        stat_ptr: usize,
    },
    SetTimes {
        accessed_time_s: i64,
        accessed_time_ns: i64,
        modified_time_s: i64,
        modified_time_ns: i64,
    }
}

#[repr(C)]
#[derive(Debug)]
pub enum VmoOp {
    GetPage { offset: usize },
    Resize { new_size: usize },
    Clone { offset: usize, len: usize },
    MapIntoProc { vaddr: usize, len: usize, vm_flags: usize },
}

#[repr(C)]
#[derive(Debug)]
pub enum ProcOp {
    /// Enqueues the initial thread of a process created suspended. Repeated calls leave it unchanged.
    Resume,
    Terminate {
        reason: u32,
    },
    GetInfo {
        info_ptr: usize,
    },
    SpawnThread {
        entry: usize,
        arg: usize,
        stack_size: usize,
        priority: u8,
    },
    InsertHandle {
        source_handle: HandleID,
        rights: AccessRights,
        descendant_rights: AccessRights,
    },
    SetFsBase {
        fs_base: usize,
    },
    Unmap {
        vaddr: usize,
        len: usize,
    },
    Mprotect {
        vaddr: usize,
        len: usize,
        prot: usize,
    },
    SendSignal {
        code: u32,
    },
    ClaimNotifications {
        signals: ProcSignalSet,
    },
    Exit {
        code: u32,
    },
    Abort {
        code: u32,
    },
    Execute {
        name_ptr: usize,
        name_len: usize,

        exec_handle: HandleID,
        interpreter: HandleID,
        cwd_handle: HandleID,
        source: HandleID,
        sink: HandleID,
        report: HandleID,

        capabilities_ptr: usize,
        capabilities_len: usize,

        args_buffer_ptr: usize,
        args_buffer_len: usize,

        env_buffer_ptr: usize,
        env_buffer_len: usize,

        caught: ProcSignalSet,

        startup_ptr: usize, // added for mlibc signal purposes. kernel can use it for whatever else
        startup_len: usize, // when it comes to native apps.
    },
}

#[repr(C)]
#[derive(Debug)]
pub enum ThreadOp {
    Kill,
    Join,
    GetID,
}

pub const PROC_NAME_LEN_MAX: usize = 128;
pub const SPAWN_ARGS_MAX: usize = 2 * 1024 * 1024;
pub const SPAWN_GRANTS_MAX: usize = 1024;
pub const NAMESPACE_BINDINGS_MAX_BYTES: usize = 16 * 1024;
pub const NAMESPACE_BINDING_HEADER_LEN: usize = 12;
pub const NAMESPACE_BINDING_OBJECT: u8 = 0;
pub const NAMESPACE_BINDING_TREE: u8 = 2;
pub const NAMESPACE_BINDING_SLOT: u8 = 3;
/// An empty synthetic directory, so a path exists without granting anything. Bindings may
/// sit beneath it. The handle must be 0 and the rights empty.
pub const NAMESPACE_BINDING_DIRECTORY: u8 = 4;

#[repr(C, u32)]
#[derive(Debug)]
pub enum ProcManOp {
    /// Creates a process from an executable handle. Arguments are supplied as NUL-terminated strings in a single buffer.
    /// start_suspended defers enqueueing the initial thread until Resume.
    Spawn {
        name_ptr: usize,
        name_len: usize,

        exec_handle: HandleID,
        root_handle: HandleID,
        root_rights: AccessRights,
        root_descendant_rights: AccessRights,
        cwd_handle: HandleID,
        cwd_rights: AccessRights,
        cwd_descendant_rights: AccessRights,
        source: HandleID,
        sink: HandleID,
        report: HandleID,
        credentials: SpawnCredentials,

        capabilities_ptr: usize,
        capabilities_len: usize,

        args_buffer_ptr: usize,
        args_buffer_len: usize,

        env_buffer_ptr: usize,
        env_buffer_len: usize,

        start_suspended: bool,
        /// Interpret byte 9 of each capability record as descendant rights.
        has_descendant_grants: bool,
        pool: HandleID,
        interpreter: HandleID,

        startup_ptr: usize, // added for mlibc signal purposes. kernel can use it for whatever else
        startup_len: usize, // when it comes to native apps.
        task_group: HandleID,
        caught: ProcSignalSet,
    } = 4,
    List {
        request_id: u32,
        offset: usize,
        sink: HandleID,
    } = 1,
    Open {
        pid: usize,
        rights: AccessRights,
    } = 2,
    CreateNamespace {
        bindings_ptr: usize,
        bindings_len: usize,
    } = 3,
}

#[repr(C)]
#[derive(Debug)]
pub enum MemManOp {
    CreatePool { limit: usize },
}

#[repr(C)]
#[derive(Debug)]
pub enum MemPoolOp {
    AllocateVmo { size: usize },
    CreateSubPool { limit: usize },
    RequestExpansion { additional_bytes: usize },
    CreateIoQueue { entries: usize },
}

#[repr(C)]
#[derive(Debug)]
pub enum WaitOp {
    One(Signal),
    Many { items_ptr: usize, count: usize },
    ManyTimed { items_ptr: usize, count: usize, timeout_ns: usize },
    ManyUntil { items_ptr: usize, count: usize, deadline_ns: usize },
}

#[repr(C)]
#[derive(Debug)]
pub enum BrokerOp {
    Request { capability: CapabilityID, requested_rights: AccessRights },
}

#[repr(C)]
#[derive(Debug)]
pub enum PortalOp {
    Offer { handle: HandleID, max_rights: AccessRights },
    Accept { offer_id: usize, requested_rights: AccessRights },
    Revoke { offer_id: usize },
    Connect { capability: CapabilityID, requested_rights: AccessRights },
    OfferWithDescendants { handle: HandleID, max_rights: AccessRights, max_descendant_rights: AccessRights },
    AcceptWithDescendants { offer_id: usize, requested_rights: AccessRights, requested_descendant_rights: AccessRights },
}

#[repr(C)]
#[derive(Debug)]
pub enum NotificationOp {
    TakeNotification,
    SetMask { signals: ProcSignalSet },
}

#[repr(C)]
#[derive(Debug)]
pub enum IoQueueOp {
    Pop { completion_ptr: usize },
}

#[repr(C)]
#[derive(Debug)]
pub enum InfoOp {
    GetSnapshot { buffer_ptr: usize, len: usize },
}

#[repr(C)]
#[derive(Debug)]
pub enum VolumeOp {
    Mount { ceiling: AccessRights },
    ExportSubtree { namespace: HandleID, path_ptr: usize, path_len: usize, ceiling: AccessRights },
    GetDiskUsage { buffer_ptr: usize },
}

#[repr(C)]
#[derive(Debug)]
pub enum TaskGroupOp {
    Signal { code: u32 },
    Terminate { reason: u32 },
    Assign { process: HandleID },
    GetInfo { info_ptr: usize },
}

#[repr(C)]
#[derive(Debug)]
pub enum VolumeInventoryOp {
    Count, 
    Describe { index: usize, buffer_ptr: usize, len: usize },
    Acquire { attachment: usize },
    CreateSystemInfo { attachment: usize },
}
