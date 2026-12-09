use alloc::boxed::Box;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::num::NonZeroU32;
use core::ptr::null;

use async_trait::async_trait;
use vespertine_abi::op::ProcManOp;
use vespertine_abi::packet::{
    KIND_ITEM,
    KIND_TYPE_DESCRIPTION,
    TYPE_FIRST_RECORD,
};
use vespertine_abi::{
    AccessRights, CapabilityGrant, CapabilityID, HandleID, Invocation, NAMESPACE_BINDING_DIRECTORY, NAMESPACE_BINDING_HEADER_LEN, NAMESPACE_BINDING_OBJECT, NAMESPACE_BINDING_SLOT, NAMESPACE_BINDING_TREE, NAMESPACE_BINDINGS_MAX_BYTES, PROC_NAME_LEN_MAX, ProcInfo, ProcessInitPackage, SPAWN_ARGS_MAX, SPAWN_GRANTS_MAX, SpawnCredentials, SysError
};
use vpacket::packet::record::Field::{
    Number,
    Text,
};
use vpacket::packet::record::{
    NUMBER,
    TEXT,
    encode_description,
    encode_record,
};
use vpacket::packet::{
    RecordDescriptor,
    ReplyBody,
    encode_item,
};

use crate::executor::Executor;
use crate::memory::PAGE_SIZE_4K;
use crate::memory::vmo::AnonymousVmo;
use crate::object::handle::HandleTable;
use crate::object::help::RightsWrapper;
use crate::object::invoke::{
    InvocationError,
    InvokeContext,
};
use crate::object::ipc::stream::{
    write_list_frame,
    write_list_reply,
};
use crate::object::mempool::MemPool;
use crate::object::namespace::resolver::adapter::{
    CheckedBinding,
    ProcessNamespace,
};
use crate::object::obj::KernelObject;
use crate::process::{
    ProcessControlBlock,
    current_process,
    find_process,
    process_snapshot,
    register_process,
};
use crate::program::env::ProcessEnvironment;
use crate::program::{
    LoaderError,
    load_elf,
};
use crate::sched::dispatch::create_user_tcb;
use crate::sched::priority::ThreadPriority;
use crate::security::credentials::Credentials;

#[derive(Debug)]
pub struct ProcessManager {}

const CAPABILITY_GRANT_LEN: usize = size_of::<CapabilityGrant>();
const _: () = assert!(CAPABILITY_GRANT_LEN == 24);

const PROCESS_RECORD: RecordDescriptor = RecordDescriptor {
    id: TYPE_FIRST_RECORD,
    name: "vespertine.os.ProcInfo",
    version: 1,
    fields: &[
        ("pid", NUMBER),
        ("user", NUMBER),
        ("name", TEXT),
        ("state", NUMBER),
        ("active_threads", NUMBER),
        ("memory_usage", NUMBER),
        ("term_reason", NUMBER),
        ("term_code", NUMBER),
        ("term_detail", NUMBER),
    ],
};

fn encode_proc_record(info: &ProcInfo) -> Result<Vec<u8>, vpacket::Error> {
    encode_record(
        PROCESS_RECORD,
        &[
            Number(info.pid as u64),
            Number(u64::from(info.user.0)),
            Text(info.name()),
            Number(info.state as u64),
            Number(info.active_threads as u64),
            Number(info.memory_usage as u64),
            Number(info.term_reason as u64),
            Number(u64::from(info.term_code)),
            Number(info.term_detail as u64),
        ],
    )
}

async fn write_process_list(sink: &dyn KernelObject, entries: &[ProcInfo], request_id: u32) -> Result<(), InvocationError> {
    let encoding_error = NonZeroU32::new(SysError::InvalidEncoding as u32).expect("InvalidEncoding is a failure status");

    let description = match encode_description(PROCESS_RECORD.id, PROCESS_RECORD.name, PROCESS_RECORD.version, PROCESS_RECORD.fields) {
        Ok(description) => description,
        Err(_) => {
            let body = ReplyBody::Failure { code: encoding_error, message: "could not encode process schema" };
            return write_list_reply(sink, request_id, body).await;
        },
    };
    write_list_frame(sink, KIND_TYPE_DESCRIPTION, &description).await?;

    for info in entries {
        let item = encode_proc_record(info).and_then(|record| encode_item(request_id, &record));
        match item {
            Ok(payload) => write_list_frame(sink, KIND_ITEM, &payload).await?,
            Err(_) => {
                let body = ReplyBody::Failure { code: encoding_error, message: "could not encode process record" };
                return write_list_reply(sink, request_id, body).await;
            },
        }
    }

    write_list_reply(sink, request_id, ReplyBody::Success(&[])).await
}

/// for a kernel invocation, addr must identify a live readable buffer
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
                root_descendant_rights,
                cwd_handle,
                cwd_rights,
                cwd_descendant_rights,
                source,
                sink,
                report,
                credentials,
                capabilities_ptr,
                capabilities_len,
                args_buffer_ptr,
                args_buffer_len,
                env_buffer_ptr,
                env_buffer_len,
                start_suspended,
                has_descendant_grants,
                pool,
                interpreter,
            }) => {
                calling_rights.err_if_no(AccessRights::CREATE)?;
                let parent_proc = current_process().ok_or(InvocationError::OutOfMemory)?;

                let executable = parent_proc.handles.read().resolve(exec_handle, AccessRights::READ | AccessRights::EXECUTE)?;
                let interpreter = (interpreter != HandleID::NONE)
                    .then(|| parent_proc.handles.read().resolve(interpreter, AccessRights::READ | AccessRights::EXECUTE))
                    .transpose()?;

                let (new_proc_root, new_proc_cwd, stdin, stdout, diagnostics, child_pool) = {
                    let handles = parent_proc.handles.read();
                    let root = handles.resolve_entry(root_handle, root_rights)?.attenuated(root_rights, root_descendant_rights)?;
                    let cwd = handles.resolve_entry(cwd_handle, cwd_rights)?.attenuated(cwd_rights, cwd_descendant_rights)?;
                    let stdin = (source != HandleID::NONE).then(|| handles.resolve(source, AccessRights::READ)).transpose()?;
                    let stdout = (sink != HandleID::NONE).then(|| handles.resolve(sink, AccessRights::WRITE)).transpose()?;
                    let diagnostics = (report != HandleID::NONE).then(|| handles.resolve(report, AccessRights::WRITE)).transpose()?;
                    let parent_pool = handles.resolve_entry(pool, AccessRights::WRITE)?;
                    let parent_pool = parent_pool.object.as_any().downcast_ref::<MemPool>().ok_or(InvocationError::TypeMismatch)?;
                    let child_pool = Arc::new(MemPool::new(None, Some(parent_pool.state().clone())));
                    (root, cwd, stdin, stdout, diagnostics, child_pool)
                };

                let child_credentials = match credentials {
                    SpawnCredentials::Inherit => parent_proc.credentials,
                    SpawnCredentials::User { user } => {
                        if !parent_proc.credentials.is_system() {
                            return Err(InvocationError::AccessDenied);
                        }
                        Credentials::new(user)
                    },
                };

                ProcessNamespace::validate_spawn(&new_proc_root, &new_proc_cwd).await?;

                let grant_bytes = capabilities_len.checked_mul(CAPABILITY_GRANT_LEN).ok_or(InvocationError::InvalidArgument)?;

                // checked before copying, so a huge length can't make us allocate
                if capabilities_len > SPAWN_GRANTS_MAX
                    || args_buffer_len.checked_add(env_buffer_len).is_none_or(|bytes| bytes > SPAWN_ARGS_MAX) {
                    return Err(InvocationError::InvalidArgument);
                }

                let mut new_proc_table = HandleTable::new(); // create a blank table

                // root handle at 0
                new_proc_table.insert_entry_at(HandleID(0), new_proc_root);

                // source handle at 2, sink handle at 3
                let (has_source, has_sink) = (stdin.is_some(), stdout.is_some());
                if let Some(source) = stdin {
                    new_proc_table.insert_at(HandleID(2), source, AccessRights::READ);
                }
                if let Some(sink) = stdout {
                    new_proc_table.insert_at(HandleID(3), sink, AccessRights::WRITE);
                }

                // memory pool at handle 4 created by ProcessControlBlock::new_unregistered() now

                // cwd handle at 5
                new_proc_table.insert_entry_at(HandleID(5), new_proc_cwd);

                // report handle as 6
                let has_report = diagnostics.is_some();
                if let Some(diagnostics) = diagnostics {
                    new_proc_table.insert_at(HandleID(6), diagnostics, AccessRights::WRITE);
                }

                // extract handles safely
                let mut child_capabilities = Vec::new();
                child_capabilities.try_reserve_exact(capabilities_len).map_err(|_| InvocationError::OutOfMemory)?;

                let parent_grants = unsafe { copy_spawn_buffer(ctx, capabilities_ptr, grant_bytes)? };
                for grant in parent_grants.chunks_exact(CAPABILITY_GRANT_LEN) {
                    let id = HandleID(usize::from_le_bytes(grant[..8].try_into().unwrap()));
                    let rights = AccessRights(grant[8]);
                    let capability = CapabilityID(usize::from_le_bytes(grant[16..24].try_into().unwrap()));
                    let descendant_rights = if has_descendant_grants { AccessRights(grant[9]) } else { AccessRights::new() };
                    let entry = parent_proc.handles.read().resolve_entry(id, rights)?.attenuated(rights, descendant_rights)?;
                    let id = new_proc_table.insert_entry(entry);
                    child_capabilities.push(CapabilityGrant { id, rights, descendant_rights, capability });
                }

                if name_len == 0 || name_len > PROC_NAME_LEN_MAX {
                    return Err(InvocationError::InvalidArgument);
                }
                let name_bytes = unsafe { copy_spawn_buffer(ctx, name_ptr, name_len)? };
                let name_str = String::from_utf8(name_bytes).map_err(|_| InvocationError::InvalidArgument)?;
                let args_buffer = unsafe { copy_spawn_buffer(ctx, args_buffer_ptr, args_buffer_len)? };
                let env_buffer =
                    if env_buffer_len == 0 { Vec::new() } else { unsafe { copy_spawn_buffer(ctx, env_buffer_ptr, env_buffer_len)? } };
                for buffer in [args_buffer.as_slice(), env_buffer.as_slice()] {
                    if !buffer.is_empty() && buffer.last() != Some(&0) {
                        return Err(InvocationError::InvalidArgument);
                    }
                }
                let argc = args_buffer.iter().filter(|&&b| b == 0).count();
                let envc = env_buffer.iter().filter(|&&b| b == 0).count();
                // each string's pointer counts against the limit too, as on Linux
                if (argc + envc) * size_of::<usize>() + args_buffer.len() + env_buffer.len() > SPAWN_ARGS_MAX {
                    return Err(InvocationError::InvalidArgument);
                }

                // create the process
                let new_proc = ProcessControlBlock::new_unregistered(new_proc_table, name_str, child_credentials, child_pool)?;

                // load_elf uses the parent's executable_handle since we are in the parent's context
                let load_result = load_elf(&executable, interpreter, &new_proc, ctx).await.map_err(|error| match error {
                    LoaderError::OutOfMemory => InvocationError::OutOfMemory,
                    LoaderError::Terminating => InvocationError::Terminating,
                    LoaderError::MissingInterpreter | LoaderError::InvalidInterpreter => InvocationError::InvalidArgument,
                    _ => InvocationError::InvalidHandle,
                })?;

                // stack building: a guard page, then the stack, with the startup payload at its top
                let stack_size = ProcessEnvironment::stack_size(&child_capabilities, &args_buffer, argc, &env_buffer);
                let stack_vmo = AnonymousVmo::new_charged_on_touch(stack_size + PAGE_SIZE_4K, new_proc.default_pool.state());

                // an overflow faults in the guard page instead of running into whatever is mapped below
                let stack = new_proc
                    .vmm
                    .write()
                    .as_mut()
                    .ok_or(InvocationError::InvalidHandle)?
                    .reserve_thread_stack(stack_size, stack_vmo.clone())
                    .map_err(|_| InvocationError::OutOfMemory)?;

                let initpkg = ProcessInitPackage {
                    root_handle: HandleID(0),
                    self_handle: HandleID(1),
                    source_handle: if has_source { HandleID(2) } else { HandleID::NONE },
                    sink_handle: if has_sink { HandleID(3) } else { HandleID::NONE },
                    report_handle: if has_report { HandleID(6) } else { HandleID::NONE },
                    memory_pool_handle: HandleID(4),
                    cwd_handle: HandleID(5),

                    capabilities_ptr: null(), // inject method sets this, so initialize with null.
                    capabilities_len,

                    argc: 0,
                    argv: null(), // same as above
                    envp: null(),

                    root_rights,
                    root_descendant_rights,
                    cwd_rights,
                    cwd_descendant_rights,
                };

                // inject the payload
                let (pkg_vaddr, safe_stack_top) = {
                    ProcessEnvironment::inject(
                        &stack_vmo,
                        stack.base,
                        stack.len,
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
                let thread = create_user_tcb(start_ip, safe_stack_top, pkg_vaddr, ThreadPriority::MEDIUM, new_proc.clone())?;

                new_proc.handles.write().insert_at(
                    HandleID(1),
                    new_proc.clone(),
                    AccessRights::READ | AccessRights::WRITE | AccessRights::MUTATE | AccessRights::CREATE,
                );

                unsafe { new_proc.install_initial_thread(thread) };
                register_process(&new_proc);

                let handle =
                    parent_proc.handles.write().insert(new_proc.clone(), AccessRights::READ | AccessRights::WRITE | AccessRights::MUTATE);

                if !start_suspended {
                    new_proc.resume_initial_thread();
                }

                Ok(handle.0)
            },
            Invocation::ProcessManager(ProcManOp::List { request_id, offset, sink }) => {
                calling_rights.err_if_no(AccessRights::LIST)?;

                let processes = process_snapshot();
                let entries: Vec<ProcInfo> = processes.iter().skip(offset).map(|process| process.snapshot_info()).collect();

                let proc = current_process().ok_or(InvocationError::InvalidHandle)?;
                let sink_obj = proc.handles.read().resolve(sink, AccessRights::WRITE)?;

                Executor::new().spawn(async move {
                    let _ = write_process_list(sink_obj.as_ref(), &entries, request_id).await;
                });

                Ok(processes.len())
            },
            Invocation::ProcessManager(ProcManOp::Open { pid, rights }) => {
                calling_rights.err_if_no(AccessRights::READ)?;

                // READ observes (info, wait). WRITE controls (signal, terminate, resume)
                // MUTATE reaches into the process (handle insertion, unmap, mprotect) and is
                // never reopened by pid: only the spawner's handle carries it
                if rights.is_empty() || !(AccessRights::READ | AccessRights::WRITE).contains(rights) {
                    return Err(InvocationError::AccessDenied);
                }

                let process = find_process(pid).ok_or(InvocationError::InvalidHandle)?;
                let caller = current_process().ok_or(InvocationError::InvalidHandle)?;

                // control needs control over the process manager, and only reaches the
                // caller's own user unless the caller is the system
                if rights.contains(AccessRights::WRITE) {
                    calling_rights.err_if_no(AccessRights::WRITE)?;
                    if !caller.credentials.is_system() && caller.credentials.user() != process.credentials.user() {
                        return Err(InvocationError::AccessDenied);
                    }
                }

                let handle = caller.handles.write().insert(process, rights);
                Ok(handle.0)
            },
            Invocation::ProcessManager(ProcManOp::CreateNamespace { bindings_ptr, bindings_len }) => {
                calling_rights.err_if_no(AccessRights::CREATE)?;
                if bindings_len > NAMESPACE_BINDINGS_MAX_BYTES {
                    return Err(InvocationError::InvalidArgument);
                }

                let bytes = unsafe { copy_spawn_buffer(ctx, bindings_ptr, bindings_len)? };
                let proc = current_process().ok_or(InvocationError::InvalidHandle)?;
                let bindings = {
                    let handles = proc.handles.read();
                    namespace_bindings_construct(&bytes, &handles)?
                };
                let namespace = ProcessNamespace::build(bindings)?;
                let handle = proc.handles.write().insert_entry(namespace);
                Ok(handle.0)
            },
            _ => Err(InvocationError::UnsupportedOperation),
        }
    }
}

fn namespace_bindings_construct(bytes: &[u8], handles: &HandleTable) -> Result<Vec<CheckedBinding>, InvocationError> {
    let mut remaining = bytes;
    let mut bindings = Vec::new();

    while !remaining.is_empty() {
        let (header, tail) = remaining.split_at_checked(NAMESPACE_BINDING_HEADER_LEN).ok_or(InvocationError::InvalidArgument)?;

        let source = u64::from_le_bytes(header[..8].try_into().unwrap());
        let source = HandleID(usize::try_from(source).map_err(|_| InvocationError::InvalidArgument)?);
        let kind = header[8];
        let ceiling = AccessRights(header[9]);
        let path_len = usize::from(u16::from_le_bytes([header[10], header[11]]));

        let (descendants, tail) = if kind == NAMESPACE_BINDING_TREE {
            let (&mask, tail) = tail.split_first().ok_or(InvocationError::InvalidArgument)?;
            (AccessRights(mask), tail)
        } else {
            (ceiling, tail)
        };
        let (path_bytes, rest) = tail.split_at_checked(path_len).ok_or(InvocationError::InvalidArgument)?;
        let path = core::str::from_utf8(path_bytes).map_err(|_| InvocationError::InvalidEncoding)?;

        // an empty directory carries no authority, so there's no handle to check
        if kind == NAMESPACE_BINDING_DIRECTORY {
            if source.0 != 0 || !ceiling.is_empty() {
                return Err(InvocationError::InvalidArgument);
            }
            bindings.try_reserve(1).map_err(|_| InvocationError::OutOfMemory)?;
            bindings.push(CheckedBinding::directory(path)?);
            remaining = rest;
            continue;
        }

        let required = if kind == NAMESPACE_BINDING_SLOT { AccessRights::TRAVERSE | AccessRights::CREATE } else { ceiling };
        let entry = handles.resolve_entry(source, required)?;
        let binding = match kind {
            NAMESPACE_BINDING_OBJECT => CheckedBinding::object(path, entry, ceiling)?,
            NAMESPACE_BINDING_TREE => CheckedBinding::tree(path, entry, ceiling, descendants)?,
            NAMESPACE_BINDING_SLOT => CheckedBinding::slot(path, entry, ceiling)?,
            _ => return Err(InvocationError::InvalidArgument),
        };
        bindings.try_reserve(1).map_err(|_| InvocationError::OutOfMemory)?;
        bindings.push(binding);
        remaining = rest;
    }

    Ok(bindings)
}
