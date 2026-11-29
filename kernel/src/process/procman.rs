use alloc::boxed::Box;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;
use core::ptr::{
    null,
};
use core::sync::atomic::Ordering;

use async_trait::async_trait;
use vespertine_abi::op::ProcManOp;
use vespertine_abi::protocol::{
    PacketFlags,
    PacketHeader,
    PacketType,
    VESPER_MAGIC,
};
use vespertine_abi::{
    AccessRights,
    CapabilityGrant,
    CapabilityID,
    FileOp,
    HandleID,
    Invocation,
    PROC_NAME_LEN_MAX,
    ProcInfo,
    ProcessInitPackage,
    SpawnCredentials,
};

use crate::executor::Executor;
use crate::memory::PAGE_SIZE_4K;
use crate::object::handle::HandleTable;
use crate::object::help::RightsWrapper;
use crate::object::invoke::{InvocationError, InvokeContext};
use crate::object::invoke::output::{encode_packet_header, encode_proc_info};
use crate::object::mempool::MemPool;
use crate::object::vfs::write_all_to_object;
use crate::process::{
    ProcessControlBlock,
    find_process,
    process_snapshot,
    register_process,
};
use crate::object::obj::KernelObject;
use crate::program::env::ProcessEnvironment;
use crate::program::{LoaderError, load_elf};
use crate::security::credentials::Credentials;
use crate::sched::dispatch::{
    create_user_tcb, create_user_thread_suspended, spawn_user_thread,
};
use crate::process::current_process;
use crate::sched::priority::ThreadPriority;
use crate::memory::vmm::{
    VmOptions, VmaBacking,
};
use crate::memory::vmo::AnonymousVmo;

#[derive(Debug)]
pub struct ProcessManager {}

const CAPABILITY_GRANT_LEN: usize = size_of::<CapabilityGrant>();
const _: () = assert!(CAPABILITY_GRANT_LEN == 24);

/// For a kernel invocation, addr must identify a live readable buffer.
unsafe fn copy_spawn_buffer(ctx: InvokeContext<'_>, addr: usize, len: usize) -> Result<Vec<u8>, InvocationError> {
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(len).map_err(|_| InvocationError::OutOfMemory)?;
    bytes.resize(len, 0);
    unsafe { ctx.read_buffer(addr, &mut bytes)? };
    Ok(bytes)
}

#[async_trait]
impl KernelObject for ProcessManager {
    fn type_name(&self) -> &'static str { "Process Manager" }

    async fn invoke(&self, invocation: Invocation, calling_rights: AccessRights, ctx: InvokeContext<'_>) -> Result<usize, InvocationError> {
        match invocation {
            Invocation::ProcessManager(ProcManOp::Spawn {
                name_ptr,
                name_len,
                exec_handle,
                root_handle,
                root_rights,
                cwd_handle,
                cwd_rights,
                source,
                sink,
                credentials,
                capabilities_ptr,
                capabilities_len,
                args_buffer_ptr,
                args_buffer_len,
                env_buffer_ptr,
                env_buffer_len,
                start_suspended,
            }) => {
                calling_rights.err_if_no(AccessRights::CREATE)?;
                let parent_proc = current_process().ok_or(InvocationError::OutOfMemory)?;

                let executable = parent_proc.handles.read().resolve(exec_handle, AccessRights::READ | AccessRights::EXECUTE)?;

                let new_proc_root = parent_proc.handles.read().resolve(root_handle, root_rights)?;
                let new_proc_cwd = parent_proc.handles.read().resolve(cwd_handle, cwd_rights)?;

                let grant_bytes = capabilities_len
                    .checked_mul(CAPABILITY_GRANT_LEN)
                    .ok_or(InvocationError::InvalidArgument)?;

                if grant_bytes.checked_add(args_buffer_len)
                    .and_then(|bytes| bytes.checked_add(env_buffer_len))
                    .is_none_or(|bytes| bytes > PAGE_SIZE_4K) {
                        return Err(InvocationError::OutOfMemory);
                }

                let mut new_proc_table = HandleTable::new(); // create a blank table

                // root handle at 1
                new_proc_table.insert_at(HandleID(0), new_proc_root, root_rights);

                // source handle at 2
                if let Ok(source_obj) = parent_proc.handles.read().resolve(source, AccessRights::READ) {
                    new_proc_table.insert_at(HandleID(2), source_obj, AccessRights::READ);
                }

                // sink handle at 3
                if let Ok(sink_obj) = parent_proc.handles.read().resolve(sink, AccessRights::WRITE) {
                    new_proc_table.insert_at(HandleID(3), sink_obj, AccessRights::WRITE);
                }

                // memory pool at handle 4 created by ProcessControlBlock::new_unregistered() now

                // cwd handle at 5
                new_proc_table.insert_at(HandleID(5), new_proc_cwd, cwd_rights);

                // extract handles safely
                let mut child_capabilities = Vec::new();
                child_capabilities.try_reserve_exact(capabilities_len).map_err(|_| InvocationError::OutOfMemory)?;

                let parent_grants = unsafe { copy_spawn_buffer(ctx, capabilities_ptr, grant_bytes)? };
                for grant in parent_grants.chunks_exact(CAPABILITY_GRANT_LEN) {
                    let id = HandleID(usize::from_le_bytes(grant[..8].try_into().unwrap()));
                    let rights = AccessRights(grant[8]);
                    let capability = CapabilityID(usize::from_le_bytes(grant[16..24].try_into().unwrap()));
                    let obj = parent_proc.handles.read().resolve(id, rights)?;
                    let id = new_proc_table.insert(obj, rights);
                    child_capabilities.push(CapabilityGrant { id, rights, capability });
                }

                // create the process
                let child_credentials = match credentials {
                    SpawnCredentials::Inherit => parent_proc.credentials,
                    SpawnCredentials::User { user } => {
                        if !parent_proc.credentials.is_system() {
                            return Err(InvocationError::AccessDenied);
                        }

                        Credentials::new(user)
                    }
                };

                if name_len == 0 || name_len > PROC_NAME_LEN_MAX {
                    return Err(InvocationError::InvalidArgument);
                }
                let name_bytes = unsafe { copy_spawn_buffer(ctx, name_ptr, name_len)? };
                let name_str = String::from_utf8(name_bytes).map_err(|_| InvocationError::InvalidArgument)?;
                let args_buffer = unsafe { copy_spawn_buffer(ctx, args_buffer_ptr, args_buffer_len)? };
                let env_buffer = if env_buffer_len == 0 {
                    Vec::new()
                } else  {
                    unsafe { copy_spawn_buffer(ctx, env_buffer_ptr, env_buffer_len)? }
                };
                for buffer in [args_buffer.as_slice(), env_buffer.as_slice()] {
                    if !buffer.is_empty() && buffer.last() != Some(&0) {
                        return Err(InvocationError::InvalidArgument)
                    }
                }
                let argc = args_buffer.iter().filter(|&&b| b == 0).count();

                // create the process
                let new_proc = ProcessControlBlock::new_unregistered(new_proc_table, name_str, child_credentials)?;

                // load_elf uses the parent's executable_handle since we are in the parent's context
                let load_result = load_elf(executable, &new_proc, ctx).await
                    .map_err(|error| match error {
                        LoaderError::OutOfMemory => InvocationError::OutOfMemory,
                        LoaderError::Terminating => InvocationError::Terminating,
                        _ => InvocationError::InvalidHandle,
                    })?;

                // stack building
                let stack_size = 1024 * 1024; // 1 MB
                let stack_vmo = AnonymousVmo::new(stack_size);

                let stack_addr = new_proc
                    .vmm
                    .write()
                    .as_mut().ok_or(InvocationError::InvalidHandle)?
                    .reserve(stack_size, VmOptions::user_rw(), VmaBacking::Vmo(stack_vmo.clone()))
                    .map_err(|_| InvocationError::OutOfMemory)?;

                let initpkg = ProcessInitPackage {
                    root_handle: HandleID(0),
                    self_handle: HandleID(1),
                    source_handle: HandleID(2),
                    sink_handle: HandleID(3),
                    memory_pool_handle: HandleID(4),
                    cwd_handle: HandleID(5),

                    capabilities_ptr: null(), // inject method sets this, so initialize with null.
                    capabilities_len,

                    argc: 0,
                    argv: null(), // same as above
                    envp: null(),
                };

                // inject the payload
                let (pkg_vaddr, safe_stack_top) = {
                    ProcessEnvironment::inject(
                        &stack_vmo,
                        stack_addr,
                        stack_size,
                        &child_capabilities,
                        &args_buffer,
                        argc,
                        &env_buffer,
                        initpkg,
                        load_result.entry_point,
                        load_result.phdr_addr,
                        load_result.phnum,
                        load_result.base_addr,
                    )?
                };

                // spawn thread, passing the struct pointer as an arg
                let start_ip = load_result.interpreter_entry.unwrap_or(load_result.entry_point);
                let thread = create_user_tcb(
                    start_ip,
                    safe_stack_top,
                    pkg_vaddr,
                    ThreadPriority::MEDIUM,
                    new_proc.clone(),
                )?;

                new_proc.handles.write().insert_at(HandleID(1), new_proc.clone(), 
                    AccessRights::READ | AccessRights::WRITE | AccessRights::MUTATE | AccessRights::CREATE);

                unsafe { new_proc.install_initial_thread(thread) };
                register_process(&new_proc);

                let handle = parent_proc.handles.write().insert(new_proc.clone(), AccessRights::READ | AccessRights::WRITE | AccessRights::MUTATE);

                if !start_suspended { new_proc.resume_initial_thread(); }

                Ok(handle.0)
            }
            Invocation::ProcessManager(ProcManOp::List { offset, sink }) => {
                calling_rights.err_if_no(AccessRights::LIST)?;

                let processes = process_snapshot();
                let entries: Vec<ProcInfo> = processes.iter().skip(offset).map(|process| process.snapshot_info()).collect();

                let proc = current_process().ok_or(InvocationError::InvalidHandle)?;
                let sink_obj = proc.handles.read().resolve(sink, AccessRights::WRITE)?;

                Executor::new().spawn(async move {
                    let mut iter = entries.iter().peekable();

                    while let Some(info) = iter.next() {
                        let header = PacketHeader {
                            magic: VESPER_MAGIC,
                            version: 1,
                            packet_flags: PacketFlags::IS_STREAM,
                            packet_type: PacketType::ProcessInfo as u32,
                            payload_len: size_of::<ProcInfo>() as u32,
                            reserved: 0,
                        };

                        let mut buffer = [0u8; size_of::<PacketHeader>() + size_of::<ProcInfo>()];
                        let (header_bytes, payload_bytes) = buffer.split_at_mut(size_of::<PacketHeader>());
                        header_bytes.copy_from_slice(&encode_packet_header(&header));
                        payload_bytes.copy_from_slice(&encode_proc_info(info));

                        if write_all_to_object(sink_obj.as_ref(), AccessRights::WRITE, &buffer).await.is_err() {
                            return;
                        }
                    }

                    let header = PacketHeader {
                        magic: VESPER_MAGIC,
                        version: 1,
                        packet_flags: PacketFlags::IS_STREAM,
                        packet_type: PacketType::ProcessInfo as u32,
                        payload_len: 0,
                        reserved: 0,
                    };

                    let buffer = encode_packet_header(&header);
                    let _ = write_all_to_object(sink_obj.as_ref(), AccessRights::WRITE, &buffer).await;
                });

                Ok(processes.len())
            }
            Invocation::ProcessManager(ProcManOp::Open { pid, rights }) => {
                calling_rights.err_if_no(AccessRights::READ)?;

                let process = find_process(pid).ok_or(InvocationError::InvalidHandle)?;
                let granted = rights & (AccessRights::READ | AccessRights::WRITE | AccessRights::MUTATE);

                if granted == AccessRights::new() {
                    return Err(InvocationError::AccessDenied);
                }

                let caller = current_process().ok_or(InvocationError::InvalidHandle)?;
                let handle = caller.handles.write().insert(process, granted);
                Ok(handle.0)
            }
            _ => Err(InvocationError::UnsupportedOperation),
        }
    }
}

