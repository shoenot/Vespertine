use core::arch::asm;

use vespertine_abi::*;

use crate::SyscallResult;

//----------------------------------------------------------//
//------------------ RAW SYSTEM CALLS ----------------------//
//----------------------------------------------------------//

/// Primary system call function. Directly calls invocations on the handle provided.
pub fn sys_invoke(handle: HandleID, op: &Invocation) -> SyscallResult<usize> {
    // rax = 0 (invoke), rdi = HandleID, rsi = Invocation structure.
    let ret: usize;
    let payload: usize;

    unsafe {
        asm!(
            "mov rax, 0",
            "syscall",
            in("rdi") handle.0,
            in("rsi") op as *const Invocation as usize,
            lateout("rax") ret,
            lateout("rdx") payload,
            out("rcx") _, // clobbered
            out("r11") _, // clobbered
        );
    }

    if ret == 0 { Ok(payload) } else { Err(SysError::from_raw(ret)) }
}

/// Top level system call function. Closes the handle.
pub fn sys_close(handle: HandleID) -> SyscallResult<()> {
    let ret: usize;
    unsafe {
        asm!(
            "mov rax, 1",
            "syscall",
            in("rdi") handle.0,
            lateout("rax") ret,
            out("rdx") _,   // clobbered
            out("rcx") _,   // clobbered
            out("r11") _,   // clobbered
        );
    }
    if ret == 0 { Ok(()) } else { Err(SysError::from_raw(ret)) }
}

/// Duplicates a handle with exact direct and descendant rights.
pub fn sys_duplicate(handle: HandleID, rights: AccessRights, descendant_rights: AccessRights) -> SyscallResult<HandleID> {
    duplicate(handle, usize::from(rights.bits()), usize::from(descendant_rights.bits()))
}

/// Duplicates a handle with the rights it already has.
pub fn sys_duplicate_same(handle: HandleID) -> SyscallResult<HandleID> { duplicate(handle, DUPLICATE_SAME, 0) }

fn duplicate(handle: HandleID, rights: usize, descendant_rights: usize) -> SyscallResult<HandleID> {
    let status: usize;
    let duplicate: usize;

    unsafe {
        asm!(
            "syscall",
            inlateout("rax") 6usize => status,
            in("rdi") handle.0,
            in("rsi") rights,
            inlateout("rdx") descendant_rights => duplicate,
            out("rcx") _,
            out("r11") _,
        );
    }

    if status == 0 { Ok(HandleID(duplicate)) } else { Err(SysError::from_raw(status)) }
}

pub fn sys_terminate(exit_code: u32) -> ! {
    unsafe {
        asm!(
            "mov rax, 2",
            "syscall",
            in("rdi") exit_code as usize,
            options(noreturn),
        );
    }
}

pub fn sys_yield() {
    unsafe {
        asm!(
            "syscall",
            inlateout("rax") 3usize => _,
            out("rdx") _,   // clobbered
            out("rcx") _,   // clobbered
            out("r11") _,   // clobbered
            options(nomem, nostack),
        );
    }
}

pub fn sys_futex_wait(addr: usize, expected: u32, deadline_ns: u64) -> SyscallResult<()> {
    let status: usize;
    unsafe {
        asm!(
            "syscall",
            inlateout("rax") 4usize => status,
            in("rdi") addr,
            in("rsi") expected,
            inlateout("rdx") deadline_ns => _,
            lateout("rcx") _,
            lateout("r11") _,
            options(nostack),
        );
    }

    if status == 0 {
        Ok(())
    } else {
        Err(SysError::from_raw(status))
    }
}

pub fn sys_futex_wake(addr: usize, count: usize) -> SyscallResult<usize> {
    let status: usize;
    let selected: usize;
    unsafe {
        asm!(
            "syscall",
            inlateout("rax") 5usize => status,
            in("rdi") addr,
            in("rsi") count,
            lateout("rdx") selected,
            lateout("rcx") _,
            lateout("r11") _,
            options(nostack),
        );
    }
    if status == 0 {
        Ok(selected)
    } else {
        Err(SysError::from_raw(status))
    }
}

//----------------------------------------------------------//
//---------------- LOCAL OPERATION HELPERS -----------------//
//----------------------------------------------------------//

pub fn sys_create_socket() -> SyscallResult<(HandleID, HandleID)> {
    let packed = sys_invoke(HandleID::LOCAL, &Invocation::Local(LocalOp::CreateSocketPair))?;
    Ok((HandleID(packed & 0xffff_ffff), HandleID(packed >> 32)))
}

pub fn sys_create_packet_pipe() -> SyscallResult<(HandleID, HandleID)> {
    let packed = sys_invoke(HandleID::LOCAL, &Invocation::Local(LocalOp::CreatePacketPipe))?;
    Ok((HandleID(packed & 0xffff_ffff), HandleID(packed >> 32)))
}

pub fn sys_create_portal(capability: CapabilityID, max_rights: AccessRights) -> SyscallResult<(HandleID, HandleID)> {
    let packed = sys_invoke(HandleID::LOCAL, &Invocation::Local(LocalOp::CreatePortal { capability, max_rights }))?;
    Ok((HandleID(packed & 0xffff_ffff), HandleID(packed >> 32)))
}

pub fn sys_create_service_portal() -> SyscallResult<HandleID> {
    sys_invoke(HandleID::LOCAL, &Invocation::Local(LocalOp::CreateServicePortal)).map(HandleID)
}

pub fn sys_create_event() -> SyscallResult<usize> { sys_invoke(HandleID::LOCAL, &Invocation::Local(LocalOp::CreateEvent)) }

pub fn sys_get_monotonic_time() -> SyscallResult<usize> { sys_invoke(HandleID::LOCAL, &Invocation::Local(LocalOp::GetMonotonicTime)) }

pub fn sys_get_time() -> SyscallResult<(usize, usize)> {
    let (mut s, mut ns) = (0, 0);
    let s_ptr = &mut s as *mut _ as usize;
    let ns_ptr = &mut ns as *mut _ as usize;
    sys_invoke(HandleID::LOCAL, &Invocation::Local(LocalOp::GetRealTime { s_ptr, ns_ptr }))?;
    Ok((s, ns))
}

pub fn sys_sleep(ns: usize) -> SyscallResult<()> {
    sys_invoke(HandleID::LOCAL, &Invocation::Local(LocalOp::Sleep { ns }))?;
    Ok(())
}

pub fn sys_get_random(buf: &mut [u8]) -> SyscallResult<usize> {
    sys_invoke(HandleID::LOCAL, &Invocation::Local(LocalOp::GetRandom { buffer_ptr: buf.as_mut_ptr() as usize, len: buf.len() }))
}

pub fn sys_get_cpu_count() -> SyscallResult<usize> { sys_invoke(HandleID::LOCAL, &Invocation::Local(LocalOp::GetCpuCount)) }

pub fn sys_get_thread_id() -> SyscallResult<usize> { sys_invoke(HandleID::LOCAL, &Invocation::Local(LocalOp::GetThreadID)) }

pub fn sys_set_thread_name(name: &str) -> SyscallResult<()> {
    let op = LocalOp::SetThreadName { name_ptr: name.as_ptr() as usize, name_len: name.len() };
    sys_invoke(HandleID::LOCAL, &Invocation::Local(op)).map(|_| ())
}

pub fn sys_replace_handle(target: HandleID, source: HandleID) -> SyscallResult<()> {
    sys_invoke(HandleID::LOCAL, &Invocation::Local(LocalOp::ReplaceHandle { target, source })).map(drop)
}

//----------------------------------------------------------//
//--------------------- SOCKET HELPERS ---------------------//
//----------------------------------------------------------//

pub fn sys_publish_packet(
    handle: HandleID,
    kind: u16,
    flags: u16,
    display_ptr: usize,
    display_len: usize,
    payload_ptr: usize,
    payload_len: usize,
) -> SyscallResult<usize> {
    let op = SocketOp::PublishPacket { kind, flags, display_ptr, display_len, payload_ptr, payload_len };
    sys_invoke(handle, &Invocation::Socket(op))
}

pub fn sys_wait(handle: HandleID, signal: Signal) -> SyscallResult<usize> { sys_invoke(handle, &Invocation::Wait(signal)) }

/// Passed as a deadline to wait without one.
pub const NO_DEADLINE: u64 = u64::MAX;

/// Waits on the first `count` items until one is pending or the monotonic clock reaches `deadline_ns`.
/// Returns 0 on timeout.
pub fn sys_wait_many_until(items: &mut [WaitItem], count: usize, deadline_ns: u64) -> SyscallResult<usize> {
    let op = LocalOp::WaitMany { items_ptr: items.as_mut_ptr() as usize, count: count.min(items.len()), deadline_ns };
    sys_invoke(HandleID::LOCAL, &Invocation::Local(op))
}

pub fn sys_wait_many(items: &mut [WaitItem], count: usize) -> SyscallResult<usize> { sys_wait_many_until(items, count, NO_DEADLINE) }

/// Like sys_wait_many_until, with the deadline `timeout_ns` from now.
pub fn sys_wait_many_timeout(items: &mut [WaitItem], count: usize, timeout_ns: u64) -> SyscallResult<usize> {
    let now = sys_get_monotonic_time()? as u64;
    sys_wait_many_until(items, count, now.saturating_add(timeout_ns).min(NO_DEADLINE - 1))
}

pub fn sys_socket_try_read(handle: HandleID, buffer_ptr: *const u8, len: usize) -> SyscallResult<usize> {
    let op = SocketOp::TryRead { buffer_ptr: buffer_ptr as *mut u8 as usize, len };
    sys_invoke(handle, &Invocation::Socket(op))
}

pub fn sys_socket_try_write(handle: HandleID, buffer_ptr: *const u8, len: usize) -> SyscallResult<usize> {
    let op = SocketOp::TryWrite { buffer_ptr: buffer_ptr as usize, len };
    sys_invoke(handle, &Invocation::Socket(op))
}

//----------------------------------------------------------//
//------------------- FILESYSTEM HELPERS -------------------//
//----------------------------------------------------------//

pub fn sys_lookup(dir: HandleID, name: &str) -> SyscallResult<HandleID> {
    let op = Invocation::Directory(DirectoryOp::Lookup { name: name.as_ptr() as usize, name_len: name.len() });
    let child_handle = sys_invoke(dir, &op)?;
    Ok(HandleID(child_handle))
}

pub fn sys_unlink(dir: HandleID, name: &str) -> SyscallResult<()> {
    let op = Invocation::Directory(DirectoryOp::Unlink { name: name.as_ptr() as usize, name_len: name.len() });
    sys_invoke(dir, &op)?;
    Ok(())
}

pub fn sys_remove_dir(parent: HandleID, name: &str) -> SyscallResult<()> {
    let op = Invocation::Directory(DirectoryOp::RemoveDir { name: name.as_ptr() as usize, name_len: name.len() });
    sys_invoke(parent, &op).map(|_| ())
}

pub fn sys_rename(source_parent: HandleID, destination_parent: HandleID, name: &str, destination_name: &str) -> SyscallResult<()> {
    let (name, name_len) = (name.as_ptr() as usize, name.len());
    let (destination_name, destination_name_len) = (destination_name.as_ptr() as usize, destination_name.len());
    let op = DirectoryOp::Rename { name, name_len, destination_parent, destination_name, destination_name_len };
    sys_invoke(source_parent, &Invocation::Directory(op)).map(|_| ())
}

pub fn sys_change_permissions(file: HandleID, new: u16) -> SyscallResult<()> {
    let op = Invocation::File(FileOp::ChangePermissions { new });
    sys_invoke(file, &op).map(|_| ())
}

pub fn sys_change_owner(file: HandleID, new: UserID) -> SyscallResult<()> {
    let op = Invocation::File(FileOp::ChangeOwner { new });
    sys_invoke(file, &op).map(|_| ())
}

pub fn sys_read(handle: HandleID, buffer_ptr: *mut u8, len: usize, offset: usize) -> SyscallResult<usize> {
    sys_invoke(handle, &Invocation::Read { offset, buffer_ptr: buffer_ptr as usize, len })
}

pub fn sys_write(handle: HandleID, buffer_ptr: *const u8, len: usize, offset: usize) -> SyscallResult<usize> {
    sys_invoke(handle, &Invocation::Write { offset, buffer_ptr: buffer_ptr as usize, len })
}

pub fn sys_set_size(handle: HandleID, size: usize) -> SyscallResult<()> { sys_invoke(handle, &Invocation::SetSize { size }).map(|_| ()) }

pub fn sys_kill(handle: HandleID, reason: u32) -> SyscallResult<()> { sys_invoke(handle, &Invocation::Terminate { reason }).map(|_| ()) }

pub unsafe trait ViewReply: Sized {
    const VIEW: View;
    fn empty() -> Self;
}

unsafe impl ViewReply for FileStat {
    const VIEW: View = View::Stat;
    fn empty() -> Self { FileStat::zeroed() }
}

unsafe impl ViewReply for FsStats {
    const VIEW: View = View::FsStats;
    fn empty() -> Self { FsStats::zeroed() }
}

unsafe impl ViewReply for ProcInfo {
    const VIEW: View = View::Process;
    fn empty() -> Self { ProcInfo::zeroed() }
}

unsafe impl ViewReply for TaskGroupInfo {
    const VIEW: View = View::TaskGroup;
    fn empty() -> Self { TaskGroupInfo { id: 0, leader: 0, members: 0 } }
}

unsafe impl ViewReply for SysInfoSnapshot {
    const VIEW: View = View::System;
    fn empty() -> Self { SysInfoSnapshot::zeroed() }
}

pub fn sys_describe<T: ViewReply>(handle: HandleID) -> SyscallResult<T> {
    let mut reply = T::empty();
    let op = Invocation::Describe { view: T::VIEW, buffer_ptr: core::ptr::from_mut(&mut reply) as usize, len: size_of::<T>() };
    sys_invoke(handle, &op)?;
    Ok(reply)
}

pub unsafe trait TakeItem: Copy {}

unsafe impl TakeItem for IoCompletion {}
unsafe impl TakeItem for PortEvent {}
unsafe impl TakeItem for ProcSignalSet {}
unsafe impl TakeItem for u64 {}
unsafe impl TakeItem for LogRecord {}

pub fn sys_take<T: TakeItem>(handle: HandleID, items: &mut [T], deadline_ns: u64) -> SyscallResult<usize> {
    let op = Invocation::Take { buffer_ptr: items.as_mut_ptr() as usize, item_len: size_of::<T>(), max: items.len(), deadline_ns };
    sys_invoke(handle, &op)
}

pub fn sys_log_append(log: HandleID, level: LogLevel, message: &[u8]) -> SyscallResult<usize> {
    let op = LogOp::Append { level, message_ptr: message.as_ptr() as usize, message_len: message.len() };
    sys_invoke(log, &Invocation::Log(op))
}

pub fn sys_write_bytes(handle: HandleID, data: &[u8]) -> SyscallResult<usize> {
    let mut written = 0;
    while written < data.len() {
        let count = sys_write(handle, data[written..].as_ptr(), data.len() - written, 0)?;
        if count == 0 {
            break;
        };
        written += count;
    }
    Ok(written)
}

pub fn sys_seek(handle: HandleID, offset: i64, whence: u8) -> SyscallResult<usize> {
    let op = Invocation::File(FileOp::Seek { offset, whence });
    sys_invoke(handle, &op)
}

pub fn sys_file_sync(handle: HandleID) -> SyscallResult<()> { sys_invoke(handle, &Invocation::File(FileOp::Sync)).map(|_| ()) }

pub fn sys_set_append(file: HandleID, enabled: bool) -> SyscallResult<()> {
    sys_invoke(file, &Invocation::File(FileOp::SetAppend { enabled: enabled as u8 })).map(|_| ())
}

pub fn sys_set_times(handle: HandleID, accessed: (i64, i64), modified: (i64, i64)) -> SyscallResult<()> {
    let op = FileOp::SetTimes {
        accessed_time_s: accessed.0,
        accessed_time_ns: accessed.1,
        modified_time_s: modified.0,
        modified_time_ns: modified.1,
    };
    sys_invoke(handle, &Invocation::File(op)).map(|_| ())
}

pub fn sys_view_path(dir: HandleID, buffer: &mut [u8]) -> SyscallResult<usize> {
    let op = DirectoryOp::ViewPath { buffer_ptr: buffer.as_mut_ptr() as usize, buffer_len: buffer.len() };
    sys_invoke(dir, &Invocation::Directory(op))
}

/// fails with WouldBlock if file is already locked
pub fn sys_file_lock(file: HandleID, exclusive: bool, wait: bool) -> SyscallResult<()> {
    sys_invoke(file, &Invocation::File(FileOp::Lock { exclusive, wait })).map(drop)
}

pub fn sys_file_unlock(file: HandleID) -> SyscallResult<()> { sys_invoke(file, &Invocation::File(FileOp::Unlock)).map(drop) }

//----------------------------------------------------------//
//----------------------- VMO HELPERS ----------------------//
//----------------------------------------------------------//

pub fn sys_mmap(mem_pool_handle: HandleID, size: usize, target_vaddr: usize, vm_flags: VmFlags) -> SyscallResult<usize> {
    let alloc_op = Invocation::MemPool(MemPoolOp::AllocateVmo { size });
    let vmo_idx = sys_invoke(mem_pool_handle, &alloc_op)?;
    let vmo_handle = HandleID(vmo_idx);

    let map_op = Invocation::Vmo(VmoOp::MapIntoProc { vaddr: target_vaddr, len: size, vm_flags });
    let mapped_addr = sys_invoke(vmo_handle, &map_op);

    let _ = sys_close(vmo_handle);
    mapped_addr
}

pub fn sys_munmap(self_handle: HandleID, vaddr: usize, len: usize) -> SyscallResult<()> {
    let unmap_op = Invocation::Proc(ProcOp::Unmap { vaddr, len });
    sys_invoke(self_handle, &unmap_op)?;
    Ok(())
}

pub fn sys_allocate_vmo(pool: HandleID, size: usize) -> SyscallResult<HandleID> {
    let op = MemPoolOp::AllocateVmo { size };
    sys_invoke(pool, &Invocation::MemPool(op)).map(HandleID)
}

pub fn sys_allocate_contiguous_vmo(pool: HandleID, size: usize) -> SyscallResult<HandleID> {
    let op = MemPoolOp::AllocateContiguousVmo { size };
    sys_invoke(pool, &Invocation::MemPool(op)).map(HandleID)
}

pub fn sys_create_sub_pool(pool: HandleID, limit: usize) -> SyscallResult<HandleID> {
    sys_invoke(pool, &Invocation::MemPool(MemPoolOp::CreateSubPool { limit })).map(HandleID)
}

//----------------------------------------------------------//
//--------------------- PROCESS HELPERS --------------------//
//----------------------------------------------------------//

pub fn sys_set_fsbase(self_handle: HandleID, fs_base: usize) -> SyscallResult<()> {
    let op = Invocation::Proc(ProcOp::SetFsBase { fs_base });
    sys_invoke(self_handle, &op)?;
    Ok(())
}

pub fn sys_send_signal(process: HandleID, signal: ProcSignal) -> SyscallResult<()> {
    let op = Invocation::Proc(ProcOp::SendSignal { code: signal as u32 });
    sys_invoke(process, &op)?;
    Ok(())
}

pub fn sys_claim_notifications(self_handle: HandleID, signals: ProcSignalSet) -> SyscallResult<HandleID> {
    let op = Invocation::Proc(ProcOp::ClaimNotifications { signals });
    let id = sys_invoke(self_handle, &op)?;
    Ok(HandleID(id))
}

pub fn sys_set_notification_mask(receiver: HandleID, signals: ProcSignalSet) -> SyscallResult<()> {
    let op = Invocation::Notification(NotificationOp::SetMask { signals });
    sys_invoke(receiver, &op)?;
    Ok(())
}

pub fn sys_abort(self_handle: HandleID, code: u32) -> SyscallResult<()> {
    let op = Invocation::Proc(ProcOp::Abort { code });
    sys_invoke(self_handle, &op)?;
    Ok(())
}

pub fn sys_map_vmo(vmo: HandleID, vaddr: usize, len: usize, vm_flags: VmFlags) -> SyscallResult<*mut u8> {
    let op = VmoOp::MapIntoProc { vaddr, len, vm_flags };
    let addr = sys_invoke(vmo, &Invocation::Vmo(op))?;
    Ok(addr as *mut u8)
}

pub fn sys_create_task_group() -> SyscallResult<HandleID> {
    sys_invoke(HandleID::LOCAL, &Invocation::Local(LocalOp::CreateTaskGroup)).map(HandleID)
}

pub fn sys_task_group_signal(group: HandleID, signal: ProcSignal) -> SyscallResult<usize> {
    sys_invoke(group, &Invocation::TaskGroup(TaskGroupOp::Signal { code: signal as u32 }))
}

pub fn sys_task_group_assign(group: HandleID, process: HandleID) -> SyscallResult<usize> {
    sys_invoke(group, &Invocation::TaskGroup(TaskGroupOp::Assign { process }))
}

pub struct SysSpawnArgs<'a> {
    pub name: &'a str,
    pub exec_handle: HandleID,
    pub interpreter: HandleID,
    pub root_handle: HandleID,
    pub root_rights: AccessRights,
    pub root_descendant_rights: AccessRights,
    pub cwd_handle: HandleID,
    pub cwd_rights: AccessRights,
    pub cwd_descendant_rights: AccessRights,
    pub source: ChannelGrant,
    pub sink: ChannelGrant,
    pub report: ChannelGrant,
    pub credentials: SpawnCredentials,
    pub capabilities: &'a [GrantRequest],
    pub root_mode: RootMode,
    pub invocation_name: &'a str,
    pub args: &'a [u8],
    pub env: &'a [u8],
    pub start_suspended: bool,
    pub pool: HandleID,
    pub startup: &'a [u8],
    pub task_group: ChannelGrant,
    pub caught: ProcSignalSet,
    pub exec_path: &'a str,
}

pub struct SysExecuteArgs<'a> {
    pub name: &'a str,
    pub exec_handle: HandleID,
    pub interpreter: HandleID,
    pub cwd: HandleID,
    pub source: ChannelGrant,
    pub sink: ChannelGrant,
    pub report: ChannelGrant,
    pub capabilities: &'a [GrantRequest],
    pub invocation_name: &'a str,
    pub args: &'a [u8],
    pub env: &'a [u8],
    pub caught: ProcSignalSet,
    pub startup: &'a [u8],
    pub exec_path: &'a str,
}

pub fn sys_spawn(manager: HandleID, args: SysSpawnArgs) -> SyscallResult<usize> {
    let request = SpawnRequest {
        root_handle: args.root_handle,
        root_rights: args.root_rights,
        root_descendant_rights: args.root_descendant_rights,
        cwd_rights: args.cwd_rights,
        cwd_descendant_rights: args.cwd_descendant_rights,
        start_suspended: args.start_suspended,
        root_mode: args.root_mode,
        credentials: args.credentials,
        pool: args.pool,
        task_group: args.task_group,
        image: ImageRequest {
            name_ptr: args.name.as_ptr() as usize,
            name_len: args.name.len(),
            exec_handle: args.exec_handle,
            interpreter: args.interpreter,
            cwd_handle: args.cwd_handle,
            source: args.source,
            sink: args.sink,
            report: args.report,
            capabilities_ptr: args.capabilities.as_ptr() as usize,
            capabilities_len: args.capabilities.len(),
            invocation_name_ptr: args.invocation_name.as_ptr() as usize,
            invocation_name_len: args.invocation_name.len(),
            args_buffer_ptr: args.args.as_ptr() as usize,
            args_buffer_len: args.args.len(),
            env_buffer_ptr: args.env.as_ptr() as usize,
            env_buffer_len: args.env.len(),
            startup_ptr: args.startup.as_ptr() as usize,
            startup_len: args.startup.len(),
            caught: args.caught,
            exec_path_ptr: args.exec_path.as_ptr() as usize,
            exec_path_len: args.exec_path.len(),
        },
    };
    sys_invoke(manager, &Invocation::ProcessManager(ProcManOp::spawn(&request)))
}

pub fn sys_execute(self_handle: HandleID, args: SysExecuteArgs) -> SysError {
    let request = ImageRequest {
        name_ptr: args.name.as_ptr() as usize,
        name_len: args.name.len(),
        exec_handle: args.exec_handle,
        interpreter: args.interpreter,
        cwd_handle: args.cwd,
        source: args.source,
        sink: args.sink,
        report: args.report,
        capabilities_ptr: args.capabilities.as_ptr() as usize,
        capabilities_len: args.capabilities.len(),
        invocation_name_ptr: args.invocation_name.as_ptr() as usize,
        invocation_name_len: args.invocation_name.len(),
        args_buffer_ptr: args.args.as_ptr() as usize,
        args_buffer_len: args.args.len(),
        env_buffer_ptr: args.env.as_ptr() as usize,
        env_buffer_len: args.env.len(),
        startup_ptr: args.startup.as_ptr() as usize,
        startup_len: args.startup.len(),
        caught: args.caught,
        exec_path_ptr: args.exec_path.as_ptr() as usize,
        exec_path_len: args.exec_path.len(),
    };
    match sys_invoke(self_handle, &Invocation::Proc(ProcOp::execute(&request))) {
        Ok(_) => unreachable!("A successful Execute never returns"),
        Err(e) => e,
    }
}

//----------------------------------------------------------//
//---------------------- VOLUME HELPERS --------------------//
//----------------------------------------------------------//

pub fn sys_attach_volume(volume: HandleID, directory: HandleID, name: &str) -> SyscallResult<()> {
    let op = VolumeOp::Attach { directory, name_ptr: name.as_ptr() as usize, name_len: name.len() };
    sys_invoke(volume, &Invocation::Volume(op)).map(drop)
}

pub fn sys_export_subtree(
    volume: HandleID,
    namespace: HandleID,
    path_ptr: *const u8,
    path_len: usize,
    ceiling: AccessRights,
) -> SyscallResult<HandleID> {
    let op = VolumeOp::ExportSubtree { namespace, path_ptr: path_ptr as usize, path_len, ceiling };
    sys_invoke(volume, &Invocation::Volume(op)).map(|id| HandleID(id))
}

//----------------------------------------------------------//
//----------------------- PORT HELPERS ---------------------//
//----------------------------------------------------------//

pub fn sys_create_port(pool: HandleID, capacity: usize) -> SyscallResult<HandleID> {
    sys_invoke(pool, &Invocation::MemPool(MemPoolOp::CreatePort { capacity })).map(HandleID)
}

/// returns the subscription handle, closing it ends the subscription
pub fn sys_port_subscribe(port: HandleID, source: HandleID, signals: Signal, cookie: u64) -> SyscallResult<HandleID> {
    sys_invoke(port, &Invocation::Port(PortOp::Subscribe { source, cookie, signals })).map(HandleID)
}

//----------------------------------------------------------//
//---------------------- DEVICE HELPERS --------------------//
//----------------------------------------------------------//

pub fn sys_device_set_bus_master(device: HandleID, enabled: bool) -> SyscallResult<()> {
    sys_invoke(device, &Invocation::Device(DeviceOp::SetBusMaster { enabled })).map(|_| ())
}

pub fn sys_device_map_resource(device: HandleID, index: u32, cache: DeviceCache) -> SyscallResult<HandleID> {
    let op = DeviceOp::MapResource { index, cache };
    sys_invoke(device, &Invocation::Device(op)).map(HandleID)
}

pub fn sys_device_configure_interrupts(device: HandleID, config: InterruptConfig) -> SyscallResult<usize> {
    let op = DeviceOp::ConfigureInterrupts { config };
    sys_invoke(device, &Invocation::Device(op))
}

pub fn sys_device_create_interrupt(device: HandleID, index: u32, affinity: InterruptAffinity) -> SyscallResult<HandleID> {
    let op = DeviceOp::CreateInterrupt { index, affinity };
    sys_invoke(device, &Invocation::Device(op)).map(HandleID)
}

pub fn sys_device_map_dma(device: HandleID, vmo: HandleID, offset: usize, len: usize, direction: DmaDirection) -> SyscallResult<HandleID> {
    let op = DeviceOp::MapDma { vmo, offset, len, direction };
    sys_invoke(device, &Invocation::Device(op)).map(HandleID)
}

pub fn sys_device_acquire(inventory: HandleID, node: DeviceNodeId) -> SyscallResult<HandleID> {
    let op = DeviceInventoryOp::Acquire { node };
    sys_invoke(inventory, &Invocation::DeviceInventory(op)).map(HandleID)
}

unsafe impl ViewReply for DeviceInfo {
    const VIEW: View = View::Device;
    fn empty() -> Self {
        DeviceInfo {
            node: DeviceNodeId(0),
            config_len: 0,
            msix_vectors: 0,
            msi_vectors: 0,
            reserved: 0,
            resources: [DeviceResource { kind: ResourceKind::ABSENT, flags: ResourceFlags::new(), size: 0 }; 6],
        }
    }
}

//----------------------------------------------------------//
//---------------------- SIGNAL HELPERS --------------------//
//----------------------------------------------------------//

pub fn sys_set_event(handle: HandleID, signals: Signal) -> SyscallResult<()> {
    sys_update_event(handle, signals, Signal::USER_0 | Signal::USER_1 | Signal::USER_2)
}

pub fn sys_update_event(handle: HandleID, set: Signal, clear: Signal) -> SyscallResult<()> {
    let op = &Invocation::SetEvent { set, clear };
    sys_invoke(handle, op).map(|_| ())
}

//----------------------------------------------------------//
//------------------- BLOCK DEVICE HELPERS -----------------//
//----------------------------------------------------------//

pub fn sys_device_create_block_queue(device: HandleID, config: BlockQueueConfig) -> SyscallResult<HandleID> {
    sys_invoke(device, &Invocation::Device(DeviceOp::CreateBlockQueue { config })).map(HandleID)
}

pub fn sys_block_exchange(queue: HandleID, replies: &[BlockReply], requests: *mut BlockRequest, requests_max: usize) -> SyscallResult<usize> {
    let op = BlockQueueOp::Exchange { replies_ptr: replies.as_ptr() as usize, replies_len: replies.len(), requests_ptr: requests as usize, requests_max };
    sys_invoke(queue, &Invocation::BlockQueue(op))
}

pub fn sys_block_open_disk(queue: HandleID) -> SyscallResult<HandleID> {
    sys_invoke(queue, &Invocation::BlockQueue(BlockQueueOp::OpenDisk)).map(HandleID)
}

pub fn sys_disk_create_volume(disk: HandleID, info: &PartitionInfo) -> SyscallResult<HandleID> {
    let op = DiskOp::CreateVolume { info_ptr: core::ptr::from_ref(info) as usize };
    sys_invoke(disk, &Invocation::Disk(op)).map(HandleID)
}

unsafe impl ViewReply for DiskInfo {
    const VIEW: View = View::Disk;
    fn empty() -> Self {
        DiskInfo { node: DeviceNodeId(0), sectors: 0, logical_block_size: 0, flags: BlockFlags::new(), unit: 0, reserved: 0 }
    }
}

unsafe impl ViewReply for PartitionInfo {
    const VIEW: View = View::Partition;
    fn empty() -> Self {
        PartitionInfo {
            node: DeviceNodeId(0),
            unit: 0,
            index: 0,
            start_sector: 0,
            total_sectors: 0,
            unique_guid: PartitionGuid([0; 16]),
            type_guid: PartitionGuid([0; 16]),
            label: [0; 36],
        }
    }
}
