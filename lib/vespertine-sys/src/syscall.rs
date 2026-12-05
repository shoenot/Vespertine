use core::arch::asm;

pub use vespertine_abi::SysError;
use vespertine_abi::{
    AccessRights, ClockOp, DirectoryOp, FileOp, FileStat, HandleID, Invocation, MemPoolOp, NotificationOp, ProcOp, ProcSignal, Signal, SocketOp, UserID, VmoOp, VolumeOp, WaitItem, WaitOp
};

//----------------------------------------------------------//
//------------------ RAW SYSTEM CALLS ----------------------//
//----------------------------------------------------------//

/// Primary system call function. Directly calls invocations on the handle provided.
pub fn sys_invoke(handle: HandleID, op: &Invocation) -> Result<usize, SysError> {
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
pub fn sys_close(handle: HandleID) -> Result<(), SysError> {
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
            "mov rax, 3",
            "syscall",
            out("rdx") _,   // clobbered
            out("rcx") _,   // clobbered
            out("r11") _,   // clobbered
            options(nomem, nostack),
        );
    }
}

pub fn sys_futex_wait(addr: usize, expected: u32) {
    unsafe {
        asm!(
            "mov rax, 4",
            "syscall",
            in("rdi") addr,
            in("rsi") expected,
            out("rax") _,   // clobbered
            out("rdx") _,   // clobbered
            out("rcx") _,   // clobbered
            out("r11") _,   // clobbered
            options(nomem, nostack),
        );
    }
}

pub fn sys_futex_wake(addr: usize, count: usize) {
    unsafe {
        asm!(
            "mov rax, 5",
            "syscall",
            in("rdi") addr,
            in("rsi") count,
            out("rax") _,   // clobbered
            out("rdx") _,   // clobbered
            out("rcx") _,   // clobbered
            out("r11") _,   // clobbered
            options(nomem, nostack),
        );
    }
}

//----------------------------------------------------------//
//--------------------- SOCKET HELPERS ---------------------//
//----------------------------------------------------------//

pub fn sys_create_socket(factory: HandleID) -> Result<(HandleID, HandleID), SysError> {
    let packed = sys_invoke(factory, &Invocation::Socket(SocketOp::Create))?;
    Ok((HandleID(packed & 0xffff_ffff), HandleID(packed >> 32)))
}

pub fn sys_create_packet_pipe(factory: HandleID) -> Result<(HandleID, HandleID), SysError> {
    let packed = sys_invoke(factory, &Invocation::Socket(SocketOp::CreatePacketPipe))?;
    Ok((HandleID(packed & 0xffff_ffff), HandleID(packed >> 32)))
}

pub fn sys_publish_packet(
    handle: HandleID, 
    kind: u16, 
    flags: u16, 
    display_ptr: usize, 
    display_len: usize, 
    payload_ptr: usize, 
    payload_len: usize
) -> Result<usize, SysError> {
    let op = SocketOp::PublishPacket { kind, flags, display_ptr, display_len, payload_ptr, payload_len };
    sys_invoke(handle, &Invocation::Socket(op))
} 

pub fn sys_wait(handle: HandleID, signal: Signal) -> Result<usize, SysError> { sys_invoke(handle, &Invocation::Wait(WaitOp::One(signal))) }

pub fn sys_wait_many_until(handle: HandleID, items: &mut [WaitItem], count: usize, deadline_ns: usize) -> Result<usize, SysError> {
    let op = WaitOp::ManyUntil { items_ptr: items.as_mut_ptr() as usize, count, deadline_ns };
    sys_invoke(handle, &Invocation::Wait(op))
}

pub fn sys_socket_try_read(handle: HandleID, buffer_ptr: *const u8, len: usize) -> Result<usize, SysError> {
    let op = SocketOp::TryRead { buffer_ptr: buffer_ptr as *mut u8 as usize, len };
    sys_invoke(handle, &Invocation::Socket(op))
}

//----------------------------------------------------------//
//------------------- FILESYSTEM HELPERS -------------------//
//----------------------------------------------------------//

pub fn sys_lookup(dir: HandleID, name: &str) -> Result<HandleID, SysError> {
    let op = Invocation::Directory(DirectoryOp::Lookup { name: name.as_ptr() as usize, name_len: name.len() });
    let child_handle = sys_invoke(dir, &op)?;
    Ok(HandleID(child_handle))
}

pub fn sys_create_file(dir: HandleID, name: &str) -> Result<HandleID, SysError> {
    let op = Invocation::Directory(DirectoryOp::CreateFile { name: name.as_ptr() as usize, name_len: name.len() });
    let child = sys_invoke(dir, &op)?;
    Ok(HandleID(child))
}

pub fn sys_create_dir(dir: HandleID, name: &str) -> Result<HandleID, SysError> {
    let op = Invocation::Directory(DirectoryOp::CreateDir { name: name.as_ptr() as usize, name_len: name.len() });
    let child = sys_invoke(dir, &op)?;
    Ok(HandleID(child))
}

pub fn sys_unlink(dir: HandleID, name: &str) -> Result<(), SysError> {
    let op = Invocation::Directory(DirectoryOp::Unlink { name: name.as_ptr() as usize, name_len: name.len() });
    sys_invoke(dir, &op)?;
    Ok(())
}

pub fn sys_remove_dir(parent: HandleID, name: &str) -> Result<(), SysError> {
    let op = Invocation::Directory(DirectoryOp::RemoveDir { name: name.as_ptr() as usize, name_len: name.len() });
    sys_invoke(parent, &op).map(|_| ())
}

pub fn sys_rename(source_parent: HandleID, destination_parent: HandleID, name: &str, destination_name: &str) -> Result<(), SysError> {
    let (name, name_len) = (name.as_ptr() as usize, name.len());
    let (destination_name, destination_name_len) = (destination_name.as_ptr() as usize, destination_name.len());
    let op = DirectoryOp::Rename { name, name_len, destination_parent, destination_name, destination_name_len };
    sys_invoke(source_parent, &Invocation::Directory(op)).map(|_| ())
}

pub fn sys_change_permissions(file: HandleID, new: u16) -> Result<(), SysError> {
    let op = Invocation::File(FileOp::ChangePermissions { new });
    sys_invoke(file, &op).map(|_| ())
}

pub fn sys_change_owner(file: HandleID, new: UserID) -> Result<(), SysError> {
    let op = Invocation::File(FileOp::ChangeOwner { new });
    sys_invoke(file, &op).map(|_| ())
}

pub fn sys_read(handle: HandleID, buffer_ptr: *mut u8, len: usize, offset: usize) -> Result<usize, SysError> {
    let op = FileOp::Read { offset, buffer_ptr: buffer_ptr as usize, len };
    sys_invoke(handle, &Invocation::File(op))
}

pub fn sys_write(handle: HandleID, buffer_ptr: *const u8, len: usize, offset: usize) -> Result<usize, SysError> {
    let op = FileOp::Write { offset, buffer_ptr: buffer_ptr as *mut u8 as usize, len };
    sys_invoke(handle, &Invocation::File(op))
}

pub fn sys_write_bytes(handle: HandleID, data: &[u8]) -> Result<usize, SysError> {
    let mut written = 0;
    while written < data.len() {
        let count = sys_write(handle, data[written..].as_ptr(), data.len() - written, 0)?;
        if count == 0 { break };
        written += count;
    }
    Ok(written)
}

pub fn sys_seek(handle: HandleID, offset: i64, whence: u8) -> Result<usize, SysError> {
    let op = Invocation::File(FileOp::Seek { offset, whence });
    sys_invoke(handle, &op)
}

pub fn sys_stat(handle: HandleID, stat: &mut FileStat) -> Result<usize, SysError> {
    let op = FileOp::Stat { stat_ptr: stat as *mut _ as usize };
    sys_invoke(handle, &Invocation::File(op))
}

pub fn sys_file_sync(handle: HandleID) -> Result<(), SysError> {
    sys_invoke(handle, &Invocation::File(FileOp::Sync)).map(|_| ())
}

//----------------------------------------------------------//
//----------------------- VMO HELPERS ----------------------//
//----------------------------------------------------------//

pub fn sys_mmap(mem_pool_handle: HandleID, size: usize, target_vaddr: usize, vm_flags: usize) -> Result<usize, SysError> {
    let alloc_op = Invocation::MemPool(MemPoolOp::AllocateVmo { size });
    let vmo_idx = sys_invoke(mem_pool_handle, &alloc_op)?;
    let vmo_handle = HandleID(vmo_idx);

    let map_op = Invocation::Vmo(VmoOp::MapIntoProc { vaddr: target_vaddr, len: size, vm_flags });
    let mapped_addr = sys_invoke(vmo_handle, &map_op);

    let _ = sys_close(vmo_handle);
    mapped_addr
}

pub fn sys_munmap(self_handle: HandleID, vaddr: usize, len: usize) -> Result<(), SysError> {
    let unmap_op = Invocation::Proc(ProcOp::Unmap { vaddr, len });
    sys_invoke(self_handle, &unmap_op)?;
    Ok(())
}

//----------------------------------------------------------//
//--------------------- PROCESS HELPERS --------------------//
//----------------------------------------------------------//

pub fn sys_set_fsbase(self_handle: HandleID, fs_base: usize) -> Result<(), SysError> {
    let op = Invocation::Proc(ProcOp::SetFsBase { fs_base });
    sys_invoke(self_handle, &op)?;
    Ok(())
}

pub fn sys_send_signal(process: HandleID, signal: ProcSignal) -> Result<(), SysError> {
    let op = Invocation::Proc(ProcOp::SendSignal { code: signal as u32 });
    sys_invoke(process, &op)?;
    Ok(())
}

pub fn sys_claim_notifications(self_handle: HandleID) -> Result<HandleID, SysError> {
    let op = Invocation::Proc(ProcOp::ClaimNotifications);
    let id = sys_invoke(self_handle, &op)?;
    Ok(HandleID(id))
}

pub fn sys_try_take_notifications(self_handle: HandleID) -> Result<usize, SysError> {
    let op = Invocation::Notification(NotificationOp::TakeNotification);
    sys_invoke(self_handle, &op)
}

pub fn sys_get_monotonic_time(self_handle: HandleID) -> Result<usize, SysError> {
    let op = Invocation::Proc(ProcOp::GetMonotonicTime);
    sys_invoke(self_handle, &op)
}

//----------------------------------------------------------//
//---------------------- CLOCK HELPERS ---------------------//
//----------------------------------------------------------//

pub fn sys_sleep(ms: usize, clock_handle: HandleID) -> Result<(), SysError> {
    let op = ClockOp::Sleep { ns: ms * 1_000_000 };
    sys_invoke(clock_handle, &Invocation::Clock(op))?;
    Ok(())
}

pub fn sys_get_time(clock_handle: HandleID) -> (usize, usize) {
    let (mut s, mut ns) = (0, 0);
    let s_ptr = &mut s as *mut _ as usize;
    let ns_ptr = &mut ns as *mut _ as usize;
    let op = Invocation::Clock(ClockOp::GetTimestamp { s_ptr, ns_ptr });
    sys_invoke(clock_handle, &op).expect("[PANIC] Failed to get time.");
    (s, ns)
}

//----------------------------------------------------------//
//---------------------- VOLUME HELPERS --------------------//
//----------------------------------------------------------//

// returns the subtree handle id
pub fn sys_mount_volume(volume: HandleID, ceiling: AccessRights) -> Result<HandleID, SysError>{
    let op = VolumeOp::Mount { ceiling };
    sys_invoke(volume, &Invocation::Volume(op)).map(|id| HandleID(id))
}

pub fn sys_export_subtree(
    volume: HandleID, 
    namespace: HandleID, 
    path_ptr: *const u8, 
    path_len: usize, 
    ceiling: AccessRights
) -> Result<HandleID, SysError> {
    let op = VolumeOp::ExportSubtree { namespace, path_ptr: path_ptr as usize, path_len, ceiling };
    sys_invoke(volume, &Invocation::Volume(op)).map(|id| HandleID(id))
}
