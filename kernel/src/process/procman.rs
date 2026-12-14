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
    AccessRights, CapabilityGrant, CapabilityID, EXEC_PATH_MAX, HandleID, ImageRequest, Invocation, NAMESPACE_BINDING_DIRECTORY, NAMESPACE_BINDING_HEADER_LEN, NAMESPACE_BINDING_OBJECT, NAMESPACE_BINDING_SLOT, NAMESPACE_BINDING_TREE, NAMESPACE_BINDINGS_MAX_BYTES, PROC_NAME_LEN_MAX, ProcInfo, ProcessInitPackage, SPAWN_ARGS_MAX, SPAWN_GRANTS_MAX, SPAWN_REQUEST_LEN, SpawnCredentials, SpawnRequest, SysError, TASK_GROUP_SLOT, decode_spawn_request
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
use crate::executor::waiter::wake_all;
use crate::memory::PAGE_SIZE_4K;
use crate::memory::vmo::AnonymousVmo;
use crate::object::HandleEntry;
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
use crate::process::task_group::TaskGroup;
use crate::process::{
    ProcessControlBlock,
    current_process,
    find_process,
    process_snapshot,
    register_process,
};
use crate::program::env::ProcessEnvironment;
use crate::program::load_elf;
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

pub(crate) unsafe fn copy_request(ctx: InvokeContext<'_>, ptr: usize, len: usize, expected: usize) -> Result<Vec<u8>, InvocationError> {
    if len != expected {
        return Err(InvocationError::InvalidArgument);
    }
    unsafe { copy_spawn_buffer(ctx, ptr, len) }
}

#[async_trait]
impl KernelObject for ProcessManager {
    fn type_name(&self) -> &'static str { "Process Manager" }

    async fn invoke(&self, invocation: Invocation, calling_rights: AccessRights, ctx: InvokeContext<'_>) -> Result<usize, InvocationError> {
        match invocation {
            Invocation::ProcessManager(ProcManOp::Spawn { request_ptr, request_len }) => {
                calling_rights.err_if_no(AccessRights::CREATE)?;
                let request = unsafe { copy_request(ctx, request_ptr, request_len, SPAWN_REQUEST_LEN)? };
                let request = decode_spawn_request(&request).map_err(|_| InvocationError::InvalidArgument)?;
                let SpawnRequest {
                    root_handle,
                    root_rights,
                    root_descendant_rights,
                    cwd_rights,
                    cwd_descendant_rights,
                    start_suspended,
                    has_descendant_grants,
                    credentials,
                    pool,
                    task_group,
                    image,
                } = request;

                let ImageRequest { exec_handle, interpreter, cwd_handle, source, sink, report, capabilities_len, caught, .. } = image;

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

                let bufs = unsafe { StartupBuffers::copy_in(ctx, &image)? };

                // join the group given, or start a new one led by the child
                let (task_group, group_entry) = {
                    let handles = parent_proc.handles.read();
                    if task_group == HandleID::NONE {
                        let group = TaskGroup::new();
                        let entry = HandleEntry::direct(group.clone(), AccessRights::READ | AccessRights::WRITE | AccessRights::MUTATE);
                        (group, entry)
                    } else {
                        let entry = handles.resolve_entry(task_group, AccessRights::MUTATE)?;
                        let group =
                            entry.object.as_any().downcast_ref::<TaskGroup>().ok_or(InvocationError::TypeMismatch)?.arc()?;
                        (group, entry.attenuated(entry.rights, entry.descendant_rights)?)
                    }
                };

                let mut new_proc_table = HandleTable::new();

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

                // cwd handle at 5
                new_proc_table.insert_entry_at(HandleID(5), new_proc_cwd);

                // report handle as 6
                let has_report = diagnostics.is_some();
                if let Some(diagnostics) = diagnostics {
                    new_proc_table.insert_at(HandleID(6), diagnostics, AccessRights::WRITE);
                }

                // task group at  7
                new_proc_table.insert_entry_at(TASK_GROUP_SLOT, group_entry);

                let child_capabilities = resolve_grants(&parent_proc.handles.read(), &mut new_proc_table, &bufs.grants, has_descendant_grants)?;

                let new_proc = ProcessControlBlock::new_unregistered(
                    new_proc_table,
                    bufs.name.clone(),
                    child_credentials,
                    child_pool,
                    task_group.clone(),
                )?;
                new_proc.lifecycle.lock().spawner = Arc::downgrade(parent_proc);
                let notifications_handle = new_proc.claim_initial_notifications(caught);

                // load_elf uses the parent's executable_handle since we are in the parent's context
                let load_result = load_elf(&executable, interpreter, &new_proc.vmm, ctx).await?;

                // stack building: a guard page, then the stack, with the startup payload at its top
                let stack_size = ProcessEnvironment::stack_size(&child_capabilities, &bufs.args, bufs.argc, &bufs.env, &bufs.exec_path, &bufs.startup);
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

                    startup_ptr: null(),
                    startup_len: bufs.startup.len(),
                    notifications_handle,
                    task_group_handle: TASK_GROUP_SLOT,
                };

                // inject the payload
                let (pkg_vaddr, safe_stack_top) = {
                    ProcessEnvironment::inject(
                        &stack_vmo,
                        stack.base,
                        stack.len,
                        &child_capabilities,
                        &bufs.args,
                        bufs.argc,
                        &bufs.env,
                        &bufs.exec_path,
                        &bufs.startup,
                        initpkg,
                        load_result.entry_point,
                        load_result.phdr_addr,
                        load_result.phnum,
                        load_result.base_addr,
                    )?
                };

                // spawn thread, passing the struct pointer as an arg
                task_group.admit(&new_proc)?;
                let start_ip = load_result.interpreter_entry.unwrap_or(load_result.entry_point);
                let thread = create_user_tcb(start_ip, safe_stack_top, pkg_vaddr, ThreadPriority::MEDIUM, new_proc.clone())
                    .inspect_err(|_| wake_all(task_group.leave(new_proc.proc_id)))?;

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

                if rights != AccessRights::READ {
                    return Err(InvocationError::AccessDenied);
                }

                let process = find_process(pid).ok_or(InvocationError::InvalidHandle)?;
                let caller = current_process().ok_or(InvocationError::InvalidHandle)?;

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

pub(crate) const STARTUP_MAX: usize = 4096;

pub(crate) struct StartupBuffers {
    pub name: String,
    pub grants: Vec<u8>,
    pub grant_count: usize,
    pub args: Vec<u8>,
    pub argc: usize,
    pub env: Vec<u8>,
    pub startup: Vec<u8>,
    pub exec_path: Vec<u8>,
}

impl StartupBuffers {
    pub(crate) unsafe fn copy_in(ctx: InvokeContext<'_>, image: &ImageRequest) -> Result<Self, InvocationError> {
        let name = (image.name_ptr, image.name_len);
        let grants = (image.capabilities_ptr, image.capabilities_len);
        let args = (image.args_buffer_ptr, image.args_buffer_len);
        let env = (image.env_buffer_ptr, image.env_buffer_len);
        let startup = (image.startup_ptr, image.startup_len);
        let exec_path = (image.exec_path_ptr, image.exec_path_len);

        let grant_bytes = grants.1.checked_mul(CAPABILITY_GRANT_LEN).ok_or(InvocationError::InvalidArgument)?;
        if grants.1 > SPAWN_GRANTS_MAX
            || startup.1 > STARTUP_MAX
            || exec_path.1 > EXEC_PATH_MAX
            || args.1.checked_add(env.1).is_none_or(|bytes| bytes > SPAWN_ARGS_MAX)
        {
            return Err(InvocationError::InvalidArgument);
        }
        if name.1 == 0 || name.1 > PROC_NAME_LEN_MAX {
            return Err(InvocationError::InvalidArgument);
        }

        let copy = |(ptr, len): (usize, usize)| -> Result<Vec<u8>, InvocationError> {
            if len == 0 { Ok(Vec::new()) } else { unsafe { copy_spawn_buffer(ctx, ptr, len) } }
        };

        let name = String::from_utf8(copy(name)?).map_err(|_| InvocationError::InvalidArgument)?;
        let grants_buf = unsafe { copy_spawn_buffer(ctx, grants.0, grant_bytes)? };
        let args = copy(args)?;
        let env = copy(env)?;
        let startup = copy(startup)?;
        let mut exec_path = copy(exec_path)?;
        if exec_path.contains(&0) {
            return Err(InvocationError::InvalidArgument);
        }
        if !exec_path.is_empty() {
            exec_path.try_reserve_exact(1).map_err(|_| InvocationError::OutOfMemory)?;
            exec_path.push(0);
        }

        for buffer in [args.as_slice(), env.as_slice()] {
            if !buffer.is_empty() && buffer.last() != Some(&0) {
                return Err(InvocationError::InvalidArgument);
            }
        }
        let argc = args.iter().filter(|&&b| b == 0).count();
        let envc = env.iter().filter(|&&b| b == 0).count();
        if (argc + envc) * size_of::<usize>() + args.len() + env.len() > SPAWN_ARGS_MAX {
            return Err(InvocationError::InvalidArgument);
        }

        Ok(Self { name, grants: grants_buf, grant_count: grants.1, args, argc, env, startup, exec_path })
    }
}

pub(crate) fn resolve_grants(
    from: &HandleTable, into: &mut HandleTable, records: &[u8], descendant: bool,
) -> Result<Vec<CapabilityGrant>, InvocationError> {
    let mut out = Vec::new();
    out.try_reserve_exact(records.len() / CAPABILITY_GRANT_LEN).map_err(|_| InvocationError::OutOfMemory)?;
    for grant in records.chunks_exact(CAPABILITY_GRANT_LEN) {
        let id = HandleID(usize::from_le_bytes(grant[..8].try_into().unwrap()));
        let rights = AccessRights(grant[8]);
        let capability = CapabilityID(usize::from_le_bytes(grant[16..24].try_into().unwrap()));
        let descendant_rights = if descendant { AccessRights(grant[9]) } else { AccessRights::new() };
        let entry = from.resolve_entry(id, rights)?.attenuated(rights, descendant_rights)?;
        let id = into.insert_entry(entry);
        out.push(CapabilityGrant { id, rights, descendant_rights, capability });
    }
    Ok(out)
}


