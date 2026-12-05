use core::fmt::Debug;

use super::*;

#[repr(C)]
#[derive(Debug)]
pub enum SocketOp {
    Create,
    TryRead { buffer_ptr: usize, len: usize },
    CreatePacketPipe,
    PublishPacket {
        kind: u16,
        flags: u16,
        display_ptr: usize,
        display_len: usize,
        payload_ptr: usize,
        payload_len: usize,
    },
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
    }
}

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
    ClaimNotifications,
    Exit {
        code: u32,
    },
    GetMonotonicTime,
}

#[repr(C)]
#[derive(Debug)]
pub enum ThreadOp {
    Kill,
    Join,
    GetID,
}

pub const PROC_NAME_LEN_MAX: usize = 128;
pub const NAMESPACE_BINDINGS_MAX_BYTES: usize = 16 * 1024;

// Each record is [handle: u64 LE][kind: u8][rights: u8][path_len: u16 LE]
// followed by path_len UTF-8 bytes. There is no padding between records.
pub const NAMESPACE_BINDING_HEADER_LEN: usize = 12;
pub const NAMESPACE_BINDING_OBJECT: u8 = 0;
pub const NAMESPACE_BINDING_SUBTREE: u8 = 1;

#[repr(C)]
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
        cwd_handle: HandleID,
        cwd_rights: AccessRights,
        source: HandleID,
        sink: HandleID,
        credentials: SpawnCredentials,

        capabilities_ptr: usize,
        capabilities_len: usize,

        args_buffer_ptr: usize,
        args_buffer_len: usize,

        env_buffer_ptr: usize,
        env_buffer_len: usize,

        start_suspended: bool,
    },
    List {
        request_id: u32,
        offset: usize,
        sink: HandleID,
    },
    Open {
        pid: usize,
        rights: AccessRights,
    },
    CreateNamespace {
        bindings_ptr: usize,
        bindings_len: usize,
    }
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
    CreateEvent,
}

#[repr(C)]
#[derive(Debug)]
pub enum ClockOp {
    GetTimestamp { s_ptr: usize, ns_ptr: usize },
    Sleep { ns: usize },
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
    Create { capability: CapabilityID, max_rights: AccessRights },
    Offer { handle: HandleID, max_rights: AccessRights },
    Accept { offer_id: usize, requested_rights: AccessRights },
    Revoke { offer_id: usize },
}

#[repr(C)]
#[derive(Debug)]
pub enum NotificationOp {
    TakeNotification,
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
    ExportSubtree {
        namespace: HandleID,
        path_ptr: usize,
        path_len: usize,
        ceiling: AccessRights,
    }
}
