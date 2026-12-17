use crate::{
    AccessRights, CapabilityID, DirectoryOp, FileOp, HandleID, IMAGE_REQUEST_LEN, ImageRequest, InfoOp, Invocation, IoQueueOp, LocalOp, MemManOp, MemPoolOp, NotificationOp, ObjectType, PortOp, PortalOp, ProcManOp, ProcOp, ProcSignalSet, SPAWN_REQUEST_LEN, Signal, SocketOp, SpawnCredentials, SpawnRequest, SysError, TaskGroupOp, ThreadOp, TransferFlags, UserID, VmoOp, VolumeInventoryOp, VolumeOp, WaitOp
};

pub const INVOCATION_WIRE_LEN: usize = 64;
const _: () = assert!(size_of::<Invocation>() == INVOCATION_WIRE_LEN);
const BAD: SysError = SysError::InvalidArgument;

fn read<const N: usize>(bytes: &[u8], at: usize) -> Result<[u8; N], SysError> {
    bytes.get(at..).and_then(|tail| tail.get(..N)).and_then(|field| field.try_into().ok()).ok_or(BAD)
}

fn u32_at(bytes: &[u8], at: usize) -> Result<u32, SysError> { Ok(u32::from_le_bytes(read(bytes, at)?)) }

fn word(bytes: &[u8], at: usize) -> Result<usize, SysError> { usize::try_from(u64::from_le_bytes(read(bytes, at)?)).map_err(|_| BAD) }

fn byte(bytes: &[u8], at: usize) -> Result<u8, SysError> { bytes.get(at).copied().ok_or(BAD) }

fn bool_at(bytes: &[u8], at: usize) -> Result<bool, SysError> {
    match byte(bytes, at)? {
        0 => Ok(false),
        1 => Ok(true),
        _ => Err(BAD),
    }
}

fn single_variant<T>(op: &[u8], decode_body: impl FnOnce(&[u8]) -> Result<T, SysError>) -> Result<T, SysError> {
    if u32_at(op, 0)? != 0 {
        return Err(BAD);
    };
    decode_body(op.get(8..).ok_or(BAD)?)
}

fn handle(b: &[u8], at: usize) -> Result<HandleID, SysError> { Ok(HandleID(word(b, at)?)) }

fn userid(b: &[u8], at: usize) -> Result<UserID, SysError> { Ok(UserID(u16::from_le_bytes(read(b, at)?))) }

fn rights(b: &[u8], at: usize) -> Result<AccessRights, SysError> { Ok(AccessRights(byte(b, at)?)) }

/// Decode an invocation copied into a local byte buffer by the dispatcher.
pub fn decode_invocation(bytes: &[u8; INVOCATION_WIRE_LEN]) -> Result<Invocation, SysError> {
    let op = &bytes[8..];
    Ok(match u32_at(bytes, 0)? {
        0 => Invocation::Local(decode_local(op)?),
        1 => Invocation::Info(decode_info(op)?),
        2 => Invocation::Directory(decode_directory(op)?),
        3 => Invocation::File(decode_file(op)?),
        4 => Invocation::Vmo(decode_vmo(op)?),
        5 => Invocation::Proc(decode_proc(op)?),
        6 => Invocation::Thread(match u32_at(op, 0)? {
            0 => ThreadOp::Kill,
            1 => ThreadOp::Join,
            2 => ThreadOp::GetID,
            _ => return Err(BAD),
        }),
        7 => Invocation::ProcessManager(decode_procman(op)?),
        8 => Invocation::MemoryManager(single_variant(op, |b| Ok(MemManOp::CreatePool { limit: word(b, 0)? }))?),
        9 => Invocation::MemPool(decode_mempool(op)?),
        10 => Invocation::Socket(decode_socket(op)?),
        11 => Invocation::Portal(decode_portal(op)?),
        12 => Invocation::Wait(decode_wait(op)?),
        13 => Invocation::Notification(decode_notification(op)?),
        14 => Invocation::IoQueue(single_variant(op, |b| Ok(IoQueueOp::Pop { completion_ptr: word(b, 0)? }))?),
        15 => Invocation::SetEvent { signals: decode_signal(bytes, 8)? },
        16 => Invocation::Volume(decode_volume(op)?),
        17 => Invocation::TaskGroup(decode_task_group(op)?),
        18 => Invocation::VolumeInventory(decode_volume_inventory(op)?),
        19 => Invocation::Port(decode_port(op)?),
        _ => return Err(BAD),
    })
}

fn decode_local(op: &[u8]) -> Result<LocalOp, SysError> {
    let b = op.get(8..).ok_or(BAD)?;
    Ok(match u32_at(op, 0)? {
        0 => LocalOp::CreateSocketPair,
        1 => LocalOp::CreatePacketPipe,
        2 => LocalOp::CreatePortal { capability: CapabilityID(word(b, 0)?), max_rights: rights(b, 8)? },
        3 => LocalOp::CreateEvent,
        4 => LocalOp::GetMonotonicTime,
        5 => LocalOp::GetRealTime { s_ptr: word(b, 0)?, ns_ptr: word(b, 8)? },
        6 => LocalOp::Sleep { ns: word(b, 0)? },
        7 => LocalOp::GetRandom { buffer_ptr: word(b, 0)?, len: word(b, 8)? },
        8 => LocalOp::CreateTaskGroup,
        _ => return Err(BAD),
    })
}

fn decode_socket(op: &[u8]) -> Result<SocketOp, SysError> {
    let body = op.get(8..).ok_or(BAD)?;
    Ok(match u32_at(op, 0)? {
        0 => SocketOp::TryRead { buffer_ptr: word(body, 0)?, len: word(body, 8)? },
        1 => SocketOp::PublishPacket {
            kind: u16::from_le_bytes(read(body, 0)?),
            flags: u16::from_le_bytes(read(body, 2)?),
            display_ptr: word(body, 8)?,
            display_len: word(body, 16)?,
            payload_ptr: word(body, 24)?,
            payload_len: word(body, 32)?,
        },
        2 => SocketOp::TryWrite { buffer_ptr: word(body, 0)?, len: word(body, 8)? },
        _ => return Err(BAD),
    })
}

fn decode_signal(b: &[u8], at: usize) -> Result<Signal, SysError> {
    let bits = u32_at(b, at)?;
    if bits & !Signal::all().bits() != 0 {
        return Err(BAD);
    };
    Ok(Signal(bits))
}

fn decode_directory(op: &[u8]) -> Result<DirectoryOp, SysError> {
    let b = op.get(8..).ok_or(BAD)?;
    Ok(match u32_at(op, 0)? {
        0 => DirectoryOp::Link { name: word(b, 0)?, name_len: word(b, 8)?, handle_id: handle(b, 16)? },
        1 => DirectoryOp::Unlink { name: word(b, 0)?, name_len: word(b, 8)? },
        2 => DirectoryOp::Lookup { name: word(b, 0)?, name_len: word(b, 8)? },
        3 => DirectoryOp::List { offset: word(b, 0)?, sink: handle(b, 8)?, request_id: u32_at(b, 16)? },
        4 => DirectoryOp::CreateFile { name: word(b, 0)?, name_len: word(b, 8)? },
        5 => DirectoryOp::CreateDir { name: word(b, 0)?, name_len: word(b, 8)? },
        6 => DirectoryOp::Resolve { start: handle(b, 0)?, path_ptr: word(b, 8)?, path_len: word(b, 16)?, rights: rights(b, 24)? },
        7 => DirectoryOp::RemoveDir { name: word(b, 0)?, name_len: word(b, 8)? },
        8 => DirectoryOp::Rename {
            name: word(b, 0)?,
            name_len: word(b, 8)?,
            destination_parent: handle(b, 16)?,
            destination_name: word(b, 24)?,
            destination_name_len: word(b, 32)?,
        },
        9 => DirectoryOp::OpenTyped {
            start: handle(b, 0)?,
            path_ptr: word(b, 8)?,
            path_len: word(b, 16)?,
            rights: rights(b, 24)?,
            expected: match u32_at(b, 28)? {
                1 => ObjectType::File,
                2 => ObjectType::Directory,
                3 => ObjectType::Other,
                _ => return Err(BAD),
            },
        },
        10 => DirectoryOp::OpenDirectory {
            start: handle(b, 0)?,
            path_ptr: word(b, 8)?,
            path_len: word(b, 16)?,
            rights: rights(b, 24)?,
            descendant_rights: rights(b, 25)?,
        },
        11 => DirectoryOp::OpenBeneath {
            path_ptr: word(b, 0)?,
            path_len: word(b, 8)?,
            rights: rights(b, 16)?,
            descendant_rights: rights(b, 17)?,
        },
        12 => DirectoryOp::ExportTree { rights: rights(b, 0)?, descendant_rights: rights(b, 1)? },
        13 => DirectoryOp::EditPath {
            start: handle(b, 0)?,
            path_ptr: word(b, 8)?,
            path_len: word(b, 16)?,
            edit: match byte(b, 24)? {
                0 => crate::PathEdit::CreateFile,
                1 => crate::PathEdit::CreateDirectory,
                2 => crate::PathEdit::Unlink,
                3 => crate::PathEdit::RemoveDirectory,
                _ => return Err(BAD),
            },
        },
        14 => DirectoryOp::RenamePath {
            start: handle(b, 0)?,
            from_ptr: word(b, 8)?,
            from_len: word(b, 16)?,
            to_ptr: word(b, 24)?,
            to_len: word(b, 32)?,
        },
        15 => DirectoryOp::ViewPath { buffer_ptr: word(b, 0)?, buffer_len: word(b, 8)? },
        16 => DirectoryOp::OpenAny {
            start: handle(b, 0)?,
            path_ptr: word(b, 8)?,
            path_len: word(b, 16)?,
            accept: match byte(b, 24)? {
                bits if bits & !crate::ACCEPT_ANY == 0 && bits != 0 => bits,
                _ => return Err(BAD),
            },
            rights: rights(b, 25)?,
            optional: rights(b, 26)?,
            directory_rights: rights(b, 27)?,
            directory_descendants: rights(b, 28)?,
        },
        _ => return Err(BAD),
    })
}

fn decode_info(op: &[u8]) -> Result<InfoOp, SysError> {
    let b = op.get(8..).ok_or(BAD)?;
    Ok(match u32_at(op, 0)? {
        0 => InfoOp::GetSnapshot { buffer_ptr: word(b, 0)?, len: word(b, 8)? },
        _ => return Err(BAD),
    })
}

fn decode_file(op: &[u8]) -> Result<FileOp, SysError> {
    let b = op.get(8..).ok_or(BAD)?;
    Ok(match u32_at(op, 0)? {
        0 => FileOp::Read { offset: word(b, 0)?, buffer_ptr: word(b, 8)?, len: word(b, 16)? },
        1 => FileOp::Write { offset: word(b, 0)?, buffer_ptr: word(b, 8)?, len: word(b, 16)? },
        2 => FileOp::Stat { stat_ptr: word(b, 0)? },
        3 => FileOp::GetVmo,
        4 => FileOp::Seek { offset: i64::from_le_bytes(read(b, 0)?), whence: byte(b, 8)? },
        5 => FileOp::Truncate { size: word(b, 0)? },
        6 => FileOp::GetPrivateVmo { offset: word(b, 0)?, len: word(b, 8)? },
        7 => FileOp::Sync,
        8 => FileOp::SubmitReadAt {
            queue: handle(b, 0)?,
            file_offset: word(b, 8)?,
            buffer: handle(b, 16)?,
            buffer_offset: word(b, 24)?,
            len: word(b, 32)?,
            cookie: word(b, 40)?,
        },
        9 => FileOp::SubmitWriteAt {
            queue: handle(b, 0)?,
            file_offset: word(b, 8)?,
            buffer: handle(b, 16)?,
            buffer_offset: word(b, 24)?,
            len: word(b, 32)?,
            cookie: word(b, 40)?,
        },
        10 => FileOp::ChangePermissions { new: u16::from_le_bytes(read(b, 0)?) },
        11 => FileOp::ChangeOwner { new: userid(b, 0)? },
        12 => FileOp::SetAppend { enabled: byte(b, 0)? },
        13 => FileOp::FilesystemStat { stat_ptr: word(b, 0)? },
        14 => FileOp::SetTimes { 
            accessed_time_s: i64::from_le_bytes(read(b, 0)?), 
            accessed_time_ns: i64::from_le_bytes(read(b, 8)?), 
            modified_time_s: i64::from_le_bytes(read(b, 16)?), 
            modified_time_ns: i64::from_le_bytes(read(b, 24)?),
        },
        _ => return Err(BAD),
    })
}

fn decode_vmo(op: &[u8]) -> Result<VmoOp, SysError> {
    let b = op.get(8..).ok_or(BAD)?;
    Ok(match u32_at(op, 0)? {
        0 => VmoOp::Resize { new_size: word(b, 0)? },
        1 => VmoOp::Clone { offset: word(b, 0)?, len: word(b, 8)? },
        2 => VmoOp::MapIntoProc { vaddr: word(b, 0)?, len: word(b, 8)?, vm_flags: word(b, 16)? },
        _ => return Err(BAD),
    })
}

fn decode_proc(op: &[u8]) -> Result<ProcOp, SysError> {
    let b = op.get(8..).ok_or(BAD)?;
    Ok(match u32_at(op, 0)? {
        0 => ProcOp::Resume,
        1 => ProcOp::Terminate { reason: u32_at(b, 0)? },
        2 => ProcOp::GetInfo { info_ptr: word(b, 0)? },
        3 => ProcOp::SpawnThread { entry: word(b, 0)?, arg: word(b, 8)?, stack_size: word(b, 16)?, priority: byte(b, 24)? },
        4 => ProcOp::InsertHandle { source_handle: handle(b, 0)?, rights: rights(b, 8)?, descendant_rights: rights(b, 9)? },
        5 => ProcOp::SetFsBase { fs_base: word(b, 0)? },
        6 => ProcOp::Unmap { vaddr: word(b, 0)?, len: word(b, 8)? },
        7 => ProcOp::Mprotect { vaddr: word(b, 0)?, len: word(b, 8)?, prot: word(b, 16)? },
        8 => ProcOp::SendSignal { code: u32_at(b, 0)? },
        9 => ProcOp::ClaimNotifications { signals: ProcSignalSet::from_bits_truncate(word(b, 0)? as u64) },
        10 => ProcOp::Exit { code: u32_at(b, 0)? },
        11 => ProcOp::Abort { code: u32_at(b, 0)? },
        12 => ProcOp::Execute { request_ptr: word(b, 0)?, request_len: word(b, 8)? },
        13 => ProcOp::ResumeAsChild,
        _ => return Err(BAD),
    })
}

fn decode_procman(op: &[u8]) -> Result<ProcManOp, SysError> {
    let b = op.get(8..).ok_or(BAD)?;
    match u32_at(op, 0)? {
        1 => Ok(ProcManOp::List { request_id: u32_at(b, 0)?, offset: word(b, 8)?, sink: handle(b, 16)? }),
        2 => Ok(ProcManOp::Open { pid: word(b, 0)?, rights: rights(b, 8)? }),
        3 => Ok(ProcManOp::CreateNamespace { bindings_ptr: word(b, 0)?, bindings_len: word(b, 8)? }),
        4 => Ok(ProcManOp::Spawn { request_ptr: word(b, 0)?, request_len: word(b, 8)? }),
        _ => Err(BAD),
    }
}

fn decode_mempool(op: &[u8]) -> Result<MemPoolOp, SysError> {
    let b = op.get(8..).ok_or(BAD)?;
    Ok(match u32_at(op, 0)? {
        0 => MemPoolOp::AllocateVmo { size: word(b, 0)? },
        1 => MemPoolOp::CreateSubPool { limit: word(b, 0)? },
        2 => MemPoolOp::RequestExpansion { additional_bytes: word(b, 0)? },
        3 => MemPoolOp::CreateIoQueue { entries: word(b, 0)? },
        4 => MemPoolOp::CreatePort { capacity: word(b, 0)? },
        _ => return Err(BAD),
    })
}

fn decode_portal(op: &[u8]) -> Result<PortalOp, SysError> {
    let b = op.get(8..).ok_or(BAD)?;
    Ok(match u32_at(op, 0)? {
        0 => PortalOp::Offer { handle: handle(b, 0)?, max_rights: rights(b, 8)? },
        1 => PortalOp::Accept { offer_id: word(b, 0)?, requested_rights: rights(b, 8)? },
        2 => PortalOp::Revoke { offer_id: word(b, 0)? },
        3 => PortalOp::Connect { capability: CapabilityID(word(b, 0)?), requested_rights: rights(b, 8)? },
        4 => PortalOp::OfferWithDescendants { handle: handle(b, 0)?, max_rights: rights(b, 8)?, max_descendant_rights: rights(b, 9)? },
        5 => PortalOp::AcceptWithDescendants {
            offer_id: word(b, 0)?,
            requested_rights: rights(b, 8)?,
            requested_descendant_rights: rights(b, 9)?,
        },
        6 => PortalOp::OfferInherited { handle: handle(b, 0)?, max_rights: rights(b, 8)?, max_descendant_rights: rights(b, 9)? },
        _ => return Err(BAD),
    })
}

fn decode_wait(op: &[u8]) -> Result<WaitOp, SysError> {
    let b = op.get(8..).ok_or(BAD)?;
    Ok(match u32_at(op, 0)? {
        0 => WaitOp::One(decode_signal(b, 0)?),
        1 => WaitOp::Many { items_ptr: word(b, 0)?, count: word(b, 8)? },
        3 => WaitOp::ManyUntil { items_ptr: word(b, 0)?, count: word(b, 8)?, deadline_ns: word(b, 16)? },
        2 => WaitOp::ManyTimed { items_ptr: word(b, 0)?, count: word(b, 8)?, timeout_ns: word(b, 16)? },
        _ => return Err(BAD),
    })
}

fn decode_volume(op: &[u8]) -> Result<VolumeOp, SysError> {
    let b = op.get(8..).ok_or(BAD)?;
    Ok(match u32_at(op, 0)? {
        0 => VolumeOp::Mount { ceiling: rights(b, 0)? },
        1 => VolumeOp::ExportSubtree { namespace: handle(b, 0)?, path_ptr: word(b, 8)?, path_len: word(b, 16)?, ceiling: rights(b, 24)? },
        2 => VolumeOp::GetDiskUsage { buffer_ptr: word(b, 0)? },
        _ => return Err(BAD),
    })
}

fn decode_notification(op: &[u8]) -> Result<NotificationOp, SysError> {
    let b = op.get(8..).ok_or(BAD)?;
    Ok(match u32_at(op, 0)? {
        0 => NotificationOp::TakeNotification,
        1 => NotificationOp::SetMask { signals: ProcSignalSet::from_bits_truncate(word(b, 0)? as u64) },
        _ => return Err(BAD),
    })
}

fn decode_task_group(op: &[u8]) -> Result<TaskGroupOp, SysError> {
    let b = op.get(8..).ok_or(BAD)?;
    Ok(match u32_at(op, 0)? {
        0 => TaskGroupOp::Signal { code: u32_at(b, 0)? },
        1 => TaskGroupOp::Terminate { reason: u32_at(b, 0)? },
        2 => TaskGroupOp::Assign { process: handle(b, 0)? },
        3 => TaskGroupOp::GetInfo { info_ptr: word(b, 0)? },
        _ => return Err(BAD),
    })
}

fn decode_volume_inventory(op: &[u8]) -> Result<VolumeInventoryOp, SysError> {
    let b = op.get(8..).ok_or(BAD)?;
    Ok(match u32_at(op, 0)? {
        0 => VolumeInventoryOp::Count,
        1 => VolumeInventoryOp::Describe { index: word(b, 0)?, buffer_ptr: word(b, 8)?, len: word(b, 16)? },
        2 => VolumeInventoryOp::Acquire { attachment: word(b, 0)? },
        3 => VolumeInventoryOp::CreateSystemInfo { attachment: word(b, 0)? },
        _ => return Err(BAD),
    })
}

pub fn decode_image_request(b: &[u8]) -> Result<ImageRequest, SysError> {
    if b.len() != IMAGE_REQUEST_LEN {
        return Err(BAD);
    }
    macro_rules! at {
        ($field:ident) => {
            core::mem::offset_of!(ImageRequest, $field)
        };
    }
    let transfer_flags = TransferFlags(byte(b, at!(transfer_flags))?);
    if !TransferFlags::SPAWN_FLAGS.contains(transfer_flags) {
        return Err(BAD);
    }
    Ok(ImageRequest {
        name_ptr: word(b, at!(name_ptr))?,
        name_len: word(b, at!(name_len))?,
        exec_handle: handle(b, at!(exec_handle))?,
        interpreter: handle(b, at!(interpreter))?,
        cwd_handle: handle(b, at!(cwd_handle))?,
        source: handle(b, at!(source))?,
        sink: handle(b, at!(sink))?,
        report: handle(b, at!(report))?,
        capabilities_ptr: word(b, at!(capabilities_ptr))?,
        capabilities_len: word(b, at!(capabilities_len))?,
        args_buffer_ptr: word(b, at!(args_buffer_ptr))?,
        args_buffer_len: word(b, at!(args_buffer_len))?,
        env_buffer_ptr: word(b, at!(env_buffer_ptr))?,
        env_buffer_len: word(b, at!(env_buffer_len))?,
        startup_ptr: word(b, at!(startup_ptr))?,
        startup_len: word(b, at!(startup_len))?,
        caught: ProcSignalSet::from_bits_truncate(word(b, at!(caught))? as u64),
        exec_path_ptr: word(b, at!(exec_path_ptr))?,
        exec_path_len: word(b, at!(exec_path_len))?,
        transfer_flags,
        invocation_name_ptr: word(b, at!(invocation_name_ptr))?,
        invocation_name_len: word(b, at!(invocation_name_len))?,
    })
}

pub fn decode_spawn_request(b: &[u8]) -> Result<SpawnRequest, SysError> {
    if b.len() != SPAWN_REQUEST_LEN {
        return Err(BAD);
    }
    macro_rules! at {
        ($field:ident) => {
            core::mem::offset_of!(SpawnRequest, $field)
        };
    }
    let credentials = match u32_at(b, at!(credentials))? {
        0 => SpawnCredentials::Inherit,
        // the User payload follows the u32 tag
        1 => SpawnCredentials::User { user: userid(b, at!(credentials) + 4)? },
        _ => return Err(BAD),
    };
    Ok(SpawnRequest {
        root_handle: handle(b, at!(root_handle))?,
        root_rights: rights(b, at!(root_rights))?,
        root_descendant_rights: rights(b, at!(root_descendant_rights))?,
        cwd_rights: rights(b, at!(cwd_rights))?,
        cwd_descendant_rights: rights(b, at!(cwd_descendant_rights))?,
        start_suspended: bool_at(b, at!(start_suspended))?,
        credentials,
        pool: handle(b, at!(pool))?,
        task_group: handle(b, at!(task_group))?,
        image: decode_image_request(&b[at!(image)..])?,
    })
}

fn decode_port(op: &[u8]) -> Result<PortOp, SysError> {
    let b = op.get(8..).ok_or(BAD)?;
    Ok(match u32_at(op, 0)? {
        0 => PortOp::Subscribe {
            source: handle(b, 0)?,
            cookie: u64::from_le_bytes(read(b, 8)?),
            signals: decode_signal(b, 16)?,
        },
        1 => PortOp::Wait { events_ptr: word(b, 0)?, max: word(b, 8)? },
        2 => PortOp::WaitUntil { events_ptr: word(b, 0)?, max: word(b, 8)?, deadline_ns: word(b, 16)? },
        _ => return Err(BAD),
    })
}
