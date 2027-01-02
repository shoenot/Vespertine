use core::fmt::Debug;

use super::*;

#[repr(C)]
#[derive(Debug, Wire, Invoke)]
pub enum LocalOp {
    #[rights()]
    CreateSocketPair,
    #[rights()]
    CreatePacketPipe,
    #[rights()]
    CreatePortal { capability: CapabilityID, max_rights: AccessRights },
    #[rights()]
    CreateEvent,
    #[rights()]
    GetMonotonicTime,
    #[rights()]
    GetRealTime { s_ptr: usize, ns_ptr: usize },
    #[rights()]
    Sleep { ns: usize },
    #[rights()]
    GetRandom { buffer_ptr: usize, len: usize },
    #[rights()]
    CreateTaskGroup,
    #[rights()]
    WaitMany { items_ptr: usize, count: usize, deadline_ns: u64 },
    #[rights()]
    GetCpuCount,
    #[rights()]
    GetThreadID,
    #[rights()]
    SetThreadName { name_ptr: usize, name_len: usize },
    #[rights()]
    ReplaceHandle { target: HandleID, source: HandleID }, // closes target 
    #[rights()]
    CreateServicePortal,
}

#[repr(C)]
#[derive(Debug, Wire, Invoke)]
pub enum SocketOp {
    #[rights(READ)]
    TryRead { buffer_ptr: usize, len: usize },
    #[rights(WRITE)]
    PublishPacket { kind: u16, flags: u16, display_ptr: usize, display_len: usize, payload_ptr: usize, payload_len: usize },
    #[rights(WRITE)]
    TryWrite { buffer_ptr: usize, len: usize },
}

#[repr(C)]
#[derive(Debug, Wire, Invoke)]
pub enum DirectoryOp {
    #[rights(CREATE)]
    Link {
        name: usize,
        name_len: usize,
        #[handle()]
        handle_id: HandleID,
    },
    #[rights(REMOVE)]
    Unlink { name: usize, name_len: usize },
    #[rights(TRAVERSE)]
    Lookup { name: usize, name_len: usize },
    #[rights(LIST)]
    List {
        offset: usize,
        #[handle(WRITE)]
        sink: HandleID,
        request_id: u32,
    },
    #[rights(REMOVE)]
    RemoveDir { name: usize, name_len: usize },
    #[rights(REMOVE)]
    Rename { name: usize, name_len: usize, destination_parent: HandleID, destination_name: usize, destination_name_len: usize },
    #[rights(TRAVERSE)]
    OpenBeneath { path_ptr: usize, path_len: usize, rights: AccessRights, descendant_rights: AccessRights },
    #[rights()]
    ExportTree { rights: AccessRights, descendant_rights: AccessRights },
    #[rights(TRAVERSE)]
    EditPath { start: HandleID, path_ptr: usize, path_len: usize, edit: PathOp },
    #[rights(TRAVERSE)]
    RenamePath { start: HandleID, from_ptr: usize, from_len: usize, to_ptr: usize, to_len: usize },
    #[rights(TRAVERSE)]
    ViewPath { buffer_ptr: usize, buffer_len: usize },
    /// directory rights for dirs, rights + available optional otherwise
    #[rights(TRAVERSE)]
    OpenAny {
        start: HandleID,
        path_ptr: usize,
        path_len: usize,
        #[validate(crate::valid_accept)]
        accept: u8,
        rights: AccessRights,
        optional: AccessRights,
        directory_rights: AccessRights,
        directory_descendants: AccessRights,
        links: LinkPolicy,
    },
    #[rights(TRAVERSE)]
    RenamePathNew { start: HandleID, from_ptr: usize, from_len: usize, to_ptr: usize, to_len: usize },
    /// gives a file a second name
    #[rights(TRAVERSE)]
    LinkPath { start: HandleID, from_ptr: usize, from_len: usize, to_ptr: usize, to_len: usize },
    #[rights(TRAVERSE)]
    Symlink { start: HandleID, target_ptr: usize, target_len: usize, path_ptr: usize, path_len: usize },
    #[rights(TRAVERSE)]
    Canonicalize { start: HandleID, path_ptr: usize, path_len: usize, buffer_ptr: usize, buffer_len: usize },
    /// Returns a watch that is readable while names have changed since it was last listed from offset 0.
    #[rights(LIST)]
    Watch,
}

#[repr(u8)]
#[derive(Debug, Wire, Clone, Copy, PartialEq, Eq)]
pub enum LinkPolicy {
    Reject,
    Follow,
    Inspect,
    NoFollow,
}

#[repr(u8)]
#[derive(Debug, Wire, Clone, Copy)]
pub enum PathOp {
    CreateFile,
    CreateDirectory,
    Unlink,
    RemoveDirectory,
    CreateTarget,
}

// ext2
pub const TIME_NOW: i64 = (1 << 30) - 1;
pub const TIME_OMIT: i64 = (1 << 30) - 2;

#[repr(C)]
#[derive(Debug, Wire, Invoke)]
pub enum FileOp {
    #[rights(READ)]
    GetVmo,
    #[rights()]
    Seek { offset: i64, whence: u8 },
    /// Copies the requested file range into private anonymous backing and returns a VMO handle.
    #[rights(READ)]
    GetPrivateVmo { offset: usize, len: usize },
    #[rights()]
    Sync,
    /// Queues a read into a VMO. The completion reports the byte count and status with the supplied cookie.
    #[rights(READ)]
    SubmitReadAt {
        #[handle(WRITE)]
        queue: HandleID,
        file_offset: usize,
        #[handle(WRITE)]
        buffer: HandleID,
        buffer_offset: usize,
        len: usize,
        cookie: usize,
    },
    /// Queues a write from a VMO. Successful completion reports acceptance into the buffered write path. Use Sync to request writeback.
    #[rights(WRITE)]
    SubmitWriteAt {
        #[handle(WRITE)]
        queue: HandleID,
        file_offset: usize,
        #[handle(READ)]
        buffer: HandleID,
        buffer_offset: usize,
        len: usize,
        cookie: usize,
    },
    #[rights(MUTATE)]
    ChangePermissions { new: u16 },
    #[rights(MUTATE)]
    ChangeOwner { new: UserID },
    #[rights(WRITE)]
    SetAppend { enabled: u8 },
    #[rights(MUTATE)]
    SetTimes { accessed_time_s: i64, accessed_time_ns: i64, modified_time_s: i64, modified_time_ns: i64 },
    #[rights()]
    Lock { exclusive: bool, wait: bool },
    #[rights()]
    Unlock,
}

#[repr(C)]
#[derive(Debug, Wire, Invoke)]
pub enum VmoOp {
    #[rights(CREATE, READ)]
    Clone { offset: usize, len: usize },
    #[rights(MUTATE, READ)]
    MapIntoProc { vaddr: usize, len: usize, vm_flags: VmFlags },
}

bitflags! {
    #[repr(C)]
    pub struct VmFlags: usize {
        const WRITE = 1 << 0;
        const EXECUTE = 1 << 1;
        /// any access faults. cannot be combined with WRITE or EXECUTE
        const GUARD = 1 << 7;
    }
}

#[repr(C)]
#[derive(Debug, Wire, Invoke)]
pub enum ProcOp {
    /// Enqueues the initial thread of a process created suspended. Repeated calls leave it unchanged.
    #[rights(WRITE)]
    Resume,
    #[rights(CREATE)]
    SpawnThread { entry: usize, arg: usize, stack_size: usize, priority: u8 },
    #[rights(MUTATE)]
    InsertHandle { source_handle: HandleID, rights: AccessRights, descendant_rights: AccessRights },
    #[rights(WRITE)]
    SetFsBase { fs_base: usize },
    #[rights(MUTATE)]
    Unmap { vaddr: usize, len: usize },
    #[rights(MUTATE)]
    Mprotect { vaddr: usize, len: usize, prot: VmFlags },
    #[rights(WRITE)]
    SendSignal { code: u32 },
    #[rights(WRITE)]
    ClaimNotifications { signals: ProcSignalSet },
    #[rights(WRITE)]
    Exit { code: u32 },
    #[rights(WRITE)]
    Abort { code: u32 },
    #[rights(MUTATE)]
    Execute { request_ptr: usize, request_len: usize },
    /// Start a suspended child and direct ChildExited to the caller.
    /// Only the first start can establish a recipient.
    #[rights(WRITE)]
    ResumeAsChild,
}

impl ProcOp {
    // request must stay alive until invocation returns
    pub fn execute(request: &ImageRequest) -> Self {
        ProcOp::Execute { request_ptr: request as *const ImageRequest as usize, request_len: IMAGE_REQUEST_LEN }
    }
}

#[repr(C)]
#[derive(Debug, Wire, Invoke)]
pub enum ThreadOp {
    #[rights(READ)]
    Join,
    #[rights(READ)]
    GetID,
}

#[repr(C, u32)]
#[derive(Debug, Wire, Invoke)]
pub enum ProcManOp {
    #[rights(LIST)]
    List {
        request_id: u32,
        offset: usize,
        #[handle(WRITE)]
        sink: HandleID,
    } = 1,
    #[rights(READ)]
    Open { pid: usize, rights: AccessRights } = 2,
    #[rights(CREATE)]
    CreateNamespace { bindings_ptr: usize, bindings_len: usize } = 3,
    #[rights(CREATE)]
    Spawn { request_ptr: usize, request_len: usize } = 4,
}

impl ProcManOp {
    // request must stay alive until invocation returns
    pub fn spawn(request: &SpawnRequest) -> Self {
        ProcManOp::Spawn { request_ptr: request as *const SpawnRequest as usize, request_len: SPAWN_REQUEST_LEN }
    }
}

#[repr(C)]
#[derive(Debug, Wire, Invoke)]
pub enum MemManOp {
    #[rights(CREATE)]
    CreatePool { limit: usize },
}

#[repr(C)]
#[derive(Debug, Wire, Invoke)]
pub enum MemPoolOp {
    #[rights(CREATE)]
    AllocateVmo { size: usize },
    #[rights(CREATE)]
    CreateSubPool { limit: usize },
    #[rights(MUTATE)]
    RequestExpansion { additional_bytes: usize },
    #[rights(CREATE)]
    CreateIoQueue { entries: usize },
    #[rights(CREATE)]
    CreatePort { capacity: usize },
    #[rights(CREATE)]
    AllocateContiguousVmo { size: usize },
}

#[repr(C)]
#[derive(Debug)]
pub enum BrokerOp {
    Request { capability: CapabilityID, requested_rights: AccessRights },
}

#[repr(C)]
#[derive(Debug, Wire, Invoke)]
pub enum PortalOp {
    #[rights(WRITE)]
    Offer { handle: HandleID, max_rights: AccessRights },
    #[rights(WRITE)]
    Accept { offer_id: usize, requested_rights: AccessRights },
    #[rights(WRITE)]
    Revoke { offer_id: usize },
    #[rights(READ)]
    Connect { capability: CapabilityID, requested_rights: AccessRights },
    #[rights(WRITE)]
    OfferWithDescendants { handle: HandleID, max_rights: AccessRights, max_descendant_rights: AccessRights },
    #[rights(WRITE)]
    AcceptWithDescendants { offer_id: usize, requested_rights: AccessRights, requested_descendant_rights: AccessRights },
    /// Zero means this entry is not inheritable. Invalid handles and excess rights are errors.
    #[rights(WRITE)]
    OfferInherited { handle: HandleID, max_rights: AccessRights, max_descendant_rights: AccessRights },
    #[rights(MUTATE)]
    Serve { capability: CapabilityID, max_rights: AccessRights },
    #[rights(WRITE)]
    SetActivatable { activatable: bool },
    #[rights(READ)]
    TryConnect { capability: CapabilityID, requested_rights: AccessRights },
}

#[repr(C)]
#[derive(Debug, Wire, Invoke)]
pub enum NotificationOp {
    #[rights(READ)]
    SetMask { signals: ProcSignalSet },
}

#[repr(C)]
#[derive(Debug, Wire, Invoke)]
pub enum VolumeOp {
    #[rights(CREATE)]
    Attach {
        #[handle(CREATE)]
        directory: HandleID,
        name_ptr: usize,
        name_len: usize,
    },
    #[rights(CREATE)]
    ExportSubtree {
        #[handle(TRAVERSE)]
        namespace: HandleID,
        path_ptr: usize,
        path_len: usize,
        ceiling: AccessRights,
    },
}

#[repr(C)]
#[derive(Debug, Wire, Invoke)]
pub enum TaskGroupOp {
    #[rights(WRITE)]
    Signal { code: u32 },
    #[rights(MUTATE)]
    Assign {
        #[handle(MUTATE)]
        process: HandleID,
    },
}

#[repr(C)]
#[derive(Debug, Wire, Invoke)]
pub enum PortOp {
    #[rights(MUTATE)]
    Subscribe { source: HandleID, cookie: u64, signals: Signal },
}

#[repr(C)]
#[derive(Debug, Wire, Invoke)]
pub enum DeviceInventoryOp {
    /// this is exclusive, can't acquire while another Device for the node is live, or if the kernel owns it
    #[rights(CREATE)]
    Acquire { node: DeviceNodeId },
}

#[repr(C)]
#[derive(Debug, Wire, Invoke)]
pub enum DeviceOp {
    #[rights(MUTATE)]
    SetBusMaster { enabled: bool },
    #[rights(READ)]
    MapResource { index: u32, cache: DeviceCache },
    #[rights(MUTATE)]
    CreateInterrupt { index: u32, affinity: InterruptAffinity },
    #[rights(MUTATE)]
    ConfigureInterrupts { config: InterruptConfig },
    #[rights(MUTATE)]
    MapDma {
        #[handle(READ)]
        vmo: HandleID,
        offset: usize,
        len: usize,
        direction: DmaDirection,
    },
    #[rights(MUTATE)]
    CreateBlockQueue { config: BlockQueueConfig },
}

#[repr(C)]
#[derive(Debug, Wire, Invoke)]
pub enum LogOp {
    /// never blocks. a full log drops its oldest records
    #[rights(WRITE)]
    Append { level: LogLevel, message_ptr: usize, message_len: usize },
}

#[repr(C)]
#[derive(Debug, Wire, Invoke)]
pub enum BlockQueueOp {
    /// reports finished requests, then collects up to requests_max new ones. never blocks. returns the number collected
    #[rights(READ, WRITE)]
    Exchange { replies_ptr: usize, replies_len: usize, requests_ptr: usize, requests_max: usize },
    #[rights(READ)]
    OpenDisk,
}

#[repr(C)]
#[derive(Debug, Wire, Invoke)]
pub enum DiskOp {
    /// takes a partitioninfo and fills in the node and unit itself
    #[rights(CREATE)]
    CreateVolume { info_ptr: usize },
}
