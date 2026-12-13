use alloc::format;

use vespertine_abi::tag::CAP_PROCMAN;
use vespertine_abi::{
    AccessRights, CapabilityGrant, CapabilityID, HandleID, Invocation, NAMESPACE_BINDING_DIRECTORY, NAMESPACE_BINDING_HEADER_LEN, NAMESPACE_BINDING_OBJECT, NAMESPACE_BINDING_SLOT, NAMESPACE_BINDING_TREE, NAMESPACE_BINDINGS_MAX_BYTES, PROC_NAME_LEN_MAX, ProcInfo, ProcManOp, ProcOp, ProcSignal, ProcSignalSet, ProcState, ProcTermReason, Signal, SpawnCredentials, UserID, WaitOp
};
use vpacket::packet::record::{
    Field,
    decode_fields,
};
extern crate alloc;
use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;

use vsys::{
    SysError,
    sys_close,
    sys_invoke,
    sys_send_signal,
};

use crate::fs::{
    Path,
    resolve,
};
use crate::packet::{
    CallResult,
    ReplyReader,
    kernel_reply_error,
};
use crate::socket::Socket;
use crate::{
    Error,
    ErrorKind,
    env,
};

struct ProcManager {
    handle: HandleID,
}

impl ProcManager {
    pub fn spawn(&self, op: ProcManOp) -> Result<HandleID, Error> {
        let result = sys_invoke(self.handle, &Invocation::ProcessManager(op)).map_err(Error::from)?;
        Ok(HandleID(result))
    }

    pub fn list(&self, offset: usize) -> Result<ReadProcesses, Error> {
        let (read_end, write_end) = Socket::new_pair()?;
        let request_id = 1; // every request already creates a fresh socket pair

        let op = ProcManOp::List { request_id, offset, sink: write_end.handle() };
        sys_invoke(self.handle, &Invocation::ProcessManager(op)).map_err(Error::from)?;
        write_end.close();

        Ok(ReadProcesses { replies: ReplyReader::new(read_end, request_id), finished: false })
    }

    pub fn open(&self, pid: usize, rights: AccessRights) -> Result<Process, Error> {
        let handle = sys_invoke(self.handle, &Invocation::ProcessManager(ProcManOp::Open { pid, rights })).map_err(Error::from)?;

        Ok(Process::from_handle(HandleID(handle)))
    }
}

fn process_manager(required: AccessRights) -> Result<ProcManager, Error> {
    let grant = env::capability(CAP_PROCMAN).ok_or_else(|| Error::access_denied("process manager was not granted".into()))?;

    if !grant.rights.contains(required) {
        return Err(Error::access_denied(format!("process manager requires {required:?}, granted {:?}", grant.rights,)));
    }

    Ok(ProcManager { handle: grant.id })
}

#[allow(dead_code)]
pub struct Process {
    handle: HandleID,
}

impl Process {
    pub fn from_handle(handle: HandleID) -> Self { Self { handle } }

    pub fn handle(&self) -> HandleID { self.handle }

    pub fn terminate(&self) -> Result<(), Error> {
        sys_invoke(self.handle, &Invocation::Proc(ProcOp::Terminate { reason: 0 })).map(|_| ()).map_err(Error::from)
    }

    pub fn info(&self) -> Result<ProcInfo, Error> { Self::info_from_handle(self.handle) }

    pub fn info_from_handle(handle: HandleID) -> Result<ProcInfo, Error> {
        let mut info = ProcInfo::zeroed();
        let op = Invocation::Proc(ProcOp::GetInfo { info_ptr: &mut info as *mut _ as usize });
        sys_invoke(handle, &op).map_err(Error::from)?;
        Ok(info)
    }

    pub fn wait(&self) -> Result<ProcInfo, Error> {
        sys_invoke(self.handle, &Invocation::Wait(WaitOp::One(Signal::TERMINATED)))
            .map_err(|error| Error::from(error).context("waiting for termination"))?;
        self.info().map_err(|error| error.context("reading exit status"))
    }

    pub fn resume(&self) -> Result<(), Error> {
        sys_invoke(self.handle, &Invocation::Proc(ProcOp::Resume)).map(|_| ()).map_err(Error::from)
    }

    pub fn send_signal(&self, signal: ProcSignal) -> Result<(), Error> { sys_send_signal(self.handle, signal).map_err(Error::from) }

    pub fn send_kill(&self) -> Result<(), Error> { self.send_signal(ProcSignal::Kill) }

    pub fn send_interrupt(&self) -> Result<(), Error> { self.send_signal(ProcSignal::Interrupt) }

    pub fn send_terminate(&self) -> Result<(), Error> { self.send_signal(ProcSignal::Terminate) }
}

#[derive(Debug, Clone, Copy)]
pub struct NamespaceRights(AccessRights);

impl NamespaceRights {
    pub const NONE: Self = Self(AccessRights::new());
    pub const FULL: Self = Self(AccessRights::all());

    pub const fn from_access_rights(rights: AccessRights) -> Self { Self(rights) }

    pub const fn as_access_rights(self) -> AccessRights { self.0 }
}

pub struct Exec {
    exec_handle: HandleID,
    owns_exec_handle: bool,
    name: String,
    argv0: String,
    args: Vec<String>,
    environment: BTreeMap<String, String>,
    root: HandleID,
    cwd: HandleID,
    source: HandleID,
    sink: HandleID,
    report: HandleID,
    credentials: SpawnCredentials,
    capabilities: Vec<CapabilityGrant>,
    namespace_rights: NamespaceRights,
    cwd_rights: AccessRights,
    root_descendant_rights: AccessRights,
    cwd_descendant_rights: AccessRights,
    start_suspended: bool,
    pool: HandleID,
    interpreter: HandleID,
    task_group: HandleID,
}

// --------------------------------------------------------//
// Handle table convention:
// Handle(0) = process root namespace
// Handle(1) = self handle
// Handle(2) = source
// Handle(3) = sink
// Handle(4) = memory pool
// Handle(5) = cwd
// --------------------------------------------------------//

impl Exec {
    pub fn from_handle(exec_handle: HandleID, argv0: String) -> Self { Self::build(exec_handle, false, argv0) }

    pub fn open(path: &Path<'_>, argv0: String) -> Result<Self, Error> {
        let exec_handle = resolve(path, AccessRights::READ | AccessRights::EXECUTE)
            .map_err(|error| error.context(format_args!("cannot open executable '{}'", path.as_str())))?;
        Ok(Self::build(exec_handle, true, argv0))
    }

    pub fn open_canonical(name: &str) -> Result<Self, Error> {
        let path_str = format!("/Programs/{}.app/bin/{}", name, name);
        let path = Path::new(&path_str);
        Self::open(&path, name.into())
    }

    pub fn name(mut self, name: &str) -> Self {
        self.name = name.into();
        self
    }

    pub fn arg(mut self, arg: String) -> Self {
        self.args.push(arg);
        self
    }

    pub fn args(mut self, args: &[String]) -> Self {
        self.args.extend_from_slice(args);
        self
    }

    pub fn env(mut self, name: &str, value: &str) -> Self {
        self.environment.insert(name.into(), value.into());
        self
    }

    pub fn root(mut self, handle: HandleID) -> Self {
        self.root = handle;
        self
    }

    pub fn cwd(mut self, handle: HandleID, rights: AccessRights) -> Self {
        self.cwd = handle;
        self.cwd_rights = rights;
        self
    }

    pub fn descendant_rights(mut self, root: AccessRights, cwd: AccessRights) -> Self {
        self.root_descendant_rights = root;
        self.cwd_descendant_rights = cwd;
        self
    }

    pub fn private_namespace(self, namespace: &Namespace, cwd: HandleID, cwd_rights: AccessRights) -> Self {
        self.root(namespace.handle())
            .namespace_rights(NamespaceRights::from_access_rights(AccessRights::TRAVERSE | AccessRights::LIST))
            .cwd(cwd, cwd_rights)
            .descendant_rights(namespace.descendant_ceiling(), AccessRights::new())
    }

    pub fn source(mut self, handle: HandleID) -> Self {
        self.source = handle;
        self
    }

    pub fn sink(mut self, handle: HandleID) -> Self {
        self.sink = handle;
        self
    }

    pub fn report(mut self, handle: HandleID) -> Self {
        self.report = handle;
        self
    }

    pub fn user(mut self, user: UserID) -> Self {
        self.credentials = SpawnCredentials::User { user };
        self
    }

    pub fn grant(self, capability: CapabilityID, rights: AccessRights) -> Result<Self, Error> {
        let grant =
            env::capability(capability).ok_or(Error { kind: ErrorKind::NotFound, message: "Must own capability to grant it".into() })?;
        self.grant_new(grant.id, capability, rights)
    }

    pub fn grant_new(mut self, id: HandleID, capability: CapabilityID, rights: AccessRights) -> Result<Self, Error> {
        let grant = CapabilityGrant::direct(id, rights, capability);
        self.capabilities.push(grant);
        Ok(self)
    }

    pub fn grant_with_descendants(mut self, grant: CapabilityGrant) -> Self {
        self.capabilities.push(grant);
        self
    }

    pub fn inherit_capabilities(mut self) -> Self {
        self.capabilities.extend(env::capabilities());
        self
    }

    pub fn inherit_credentials(mut self) -> Self {
        self.credentials = SpawnCredentials::Inherit;
        self
    }

    pub fn namespace_rights(mut self, rights: NamespaceRights) -> Self {
        self.namespace_rights = rights;
        self
    }

    pub fn start_suspended(mut self) -> Self {
        self.start_suspended = true;
        self
    }

    pub fn pool(mut self, handle: HandleID) -> Self {
        self.pool = handle;
        self
    }

    pub fn interpreter(mut self, handle: HandleID) -> Self {
        self.interpreter = handle;
        self
    }

    pub fn task_group(mut self, handle: HandleID) -> Self {
        self.task_group = handle;
        self
    }

    pub fn new_task_group(mut self) -> Self {
        self.task_group = HandleID::NONE;
        self
    }

    pub fn build(exec_handle: HandleID, owns_exec_handle: bool, argv0: String) -> Self {
        Self {
            exec_handle,
            owns_exec_handle,
            name: argv0.clone(),
            argv0,
            args: Vec::new(),
            environment: BTreeMap::new(),
            root: env::root(),
            cwd: env::cwd(),
            source: env::source(),
            sink: env::sink(),
            report: env::report(),
            credentials: SpawnCredentials::Inherit,
            capabilities: Vec::new(),
            namespace_rights: NamespaceRights::NONE,
            cwd_rights: AccessRights::TRAVERSE | AccessRights::LIST,
            root_descendant_rights: AccessRights::new(),
            cwd_descendant_rights: AccessRights::new(),
            start_suspended: false,
            pool: env::memory_pool(),
            interpreter: HandleID::NONE,
            task_group: env::task_group(),
        }
    }

    pub fn spawn_with_manager(self, manager: HandleID) -> Result<Process, Error> {
        // null terminated args buffer
        let mut args_buf = Vec::new();
        args_buf.extend_from_slice(self.argv0.as_bytes()); // append program name as arg[0]
        args_buf.push(0);
        for arg in &self.args {
            args_buf.extend_from_slice(arg.as_bytes());
            args_buf.push(0);
        }
        let env_buf = encode_env(&self.environment)?;
        let op = ProcManOp::Spawn {
            name_ptr: self.name.as_ptr() as usize,
            name_len: self.name.len(),
            exec_handle: self.exec_handle,
            root_handle: self.root,
            root_rights: self.namespace_rights.as_access_rights(),
            root_descendant_rights: self.root_descendant_rights,
            source: self.source,
            sink: self.sink,
            report: self.report,
            credentials: self.credentials,
            cwd_handle: self.cwd,
            cwd_rights: self.cwd_rights,
            cwd_descendant_rights: self.cwd_descendant_rights,
            capabilities_ptr: self.capabilities.as_ptr() as usize,
            capabilities_len: self.capabilities.len(),
            args_buffer_ptr: args_buf.as_ptr() as usize,
            args_buffer_len: args_buf.len(),
            env_buffer_ptr: env_buf.as_ptr() as usize,
            env_buffer_len: env_buf.len(),
            start_suspended: self.start_suspended,
            has_descendant_grants: true,
            pool: self.pool,
            interpreter: self.interpreter,
            startup_ptr: 0,
            startup_len: 0,
            task_group: self.task_group,
            caught: ProcSignalSet::EMPTY,
        };

        let id = sys_invoke(manager, &Invocation::ProcessManager(op))
            .map_err(Error::from)
            .map_err(|error| error.context(format_args!("cannot spawn '{}'", self.name)))?;

        Ok(Process { handle: HandleID(id) })
    }

    pub fn spawn(self) -> Result<Process, Error> {
        let manager = process_manager(AccessRights::CREATE)?;
        self.spawn_with_manager(manager.handle)
    }
}

impl Drop for Exec {
    fn drop(&mut self) {
        if self.owns_exec_handle {
            let _ = sys_close(self.exec_handle);
        }
    }
}

impl Drop for Process {
    fn drop(&mut self) { let _ = sys_close(self.handle); }
}

pub struct ReadProcesses {
    replies: ReplyReader<Socket>,
    finished: bool,
}

fn decode_process_record(value: &CallResult) -> Result<ProcInfo, Error> {
    let schema = value.schema().ok_or_else(|| Error::invalid_encoding("expected a process record".into()))?;

    if schema.name != "vespertine.os.ProcInfo" || schema.version != 1 {
        return Err(Error::invalid_encoding("unsupported process record schema".into()));
    }

    let fields = decode_fields(schema, value.bytes())?;
    let field = |name: &str| {
        schema
            .fields
            .iter()
            .zip(&fields)
            .find_map(|((key, _), value)| (key.as_str() == name).then_some(value))
            .ok_or_else(|| Error::invalid_encoding(format!("missing process field '{name}'")))
    };
    let number = |name: &str| match field(name)? {
        Field::Number(value) => Ok(*value),
        _ => Err(Error::invalid_encoding(format!("expected a number for process field '{name}'"))),
    };
    let out_of_range = |name: &str| Error::invalid_encoding(format!("process field '{name}' is out of range"));

    let Field::Text(name) = field("name")? else {
        return Err(Error::invalid_encoding("expected text for process name".into()));
    };
    if name.len() > PROC_NAME_LEN_MAX {
        return Err(out_of_range("name"));
    }

    let mut info = ProcInfo::zeroed();
    info.pid = usize::try_from(number("pid")?).map_err(|_| out_of_range("pid"))?;
    info.user = UserID(u16::try_from(number("user")?).map_err(|_| out_of_range("user"))?);
    info.set_name(name);
    info.state = match number("state")? {
        value if value == ProcState::Running as u64 => ProcState::Running,
        value if value == ProcState::Terminating as u64 => ProcState::Terminating,
        value if value == ProcState::Terminated as u64 => ProcState::Terminated,
        value if value == ProcState::Suspended as u64 => ProcState::Suspended,
        _ => return Err(out_of_range("state")),
    };
    info.active_threads = usize::try_from(number("active_threads")?).map_err(|_| out_of_range("active_threads"))?;
    info.memory_usage = usize::try_from(number("memory_usage")?).map_err(|_| out_of_range("memory_usage"))?;
    info.term_reason = match number("term_reason")? {
        value if value == ProcTermReason::None as u64 => ProcTermReason::None,
        value if value == ProcTermReason::Exited as u64 => ProcTermReason::Exited,
        value if value == ProcTermReason::Terminated as u64 => ProcTermReason::Terminated,
        value if value == ProcTermReason::Faulted as u64 => ProcTermReason::Faulted,
        value if value == ProcTermReason::TerminatedBySignal as u64 => ProcTermReason::TerminatedBySignal,
        _ => return Err(out_of_range("term_reason")),
    };
    info.term_code = u32::try_from(number("term_code")?).map_err(|_| out_of_range("term_code"))?;
    info.term_detail = usize::try_from(number("term_detail")?).map_err(|_| out_of_range("term_detail"))?;
    Ok(info)
}

impl Iterator for ReadProcesses {
    type Item = Result<ProcInfo, Error>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.finished {
            return None;
        }

        let result =
            self.replies.next_item().map_err(kernel_reply_error).and_then(|item| item.as_ref().map(decode_process_record).transpose());
        if !matches!(&result, Ok(Some(_))) {
            self.finished = true;
        }
        result.transpose()
    }
}

pub fn list_processes() -> Result<ReadProcesses, Error> { process_manager(AccessRights::LIST)?.list(0) }

pub fn open_process(pid: usize, rights: AccessRights) -> Result<Process, Error> { process_manager(AccessRights::READ)?.open(pid, rights) }

fn encode_env(env: &BTreeMap<String, String>) -> Result<Vec<u8>, Error> {
    let mut bytes = Vec::new();
    for (name, value) in env {
        if name.is_empty() || name.as_bytes().contains(&b'=') || name.as_bytes().contains(&0) || value.as_bytes().contains(&0) {
            return Err(Error::invalid_argument("invalid environment entry".into()));
        }
        bytes.extend_from_slice(name.as_bytes());
        bytes.push(b'=');
        bytes.extend_from_slice(value.as_bytes());
        bytes.push(0);
    }
    Ok(bytes)
}

pub enum NamespaceSource {
    Object(HandleID),
    Tree {
        handle: HandleID,
        descendant_ceiling: AccessRights,
    },
    Slot(HandleID),
    /// an empty directory, so the path exists. bind it with empty rights
    Directory,
}

pub struct NamespaceBinding<'a> {
    pub destination: &'a str,
    pub source: NamespaceSource,
    pub ceiling: AccessRights,
}

pub struct Namespace(HandleID, AccessRights);

impl Namespace {
    pub fn create(bindings: &[NamespaceBinding<'_>]) -> Result<Self, Error> {
        let manager = process_manager(AccessRights::CREATE)?;
        Self::create_with_manager(manager.handle, bindings)
    }

    pub fn create_with_manager(manager: HandleID, bindings: &[NamespaceBinding<'_>]) -> Result<Self, Error> {
        let mut bytes = Vec::new();
        let mut descendants = AccessRights::new();

        for binding in bindings {
            let path = binding.destination.as_bytes();
            let path_len = u16::try_from(path.len()).map_err(|_| Error::from(SysError::NameTooLong))?;
            let (source, kind, descendant_ceiling) = match &binding.source {
                NamespaceSource::Object(handle) => (*handle, NAMESPACE_BINDING_OBJECT, None),
                NamespaceSource::Tree { handle, descendant_ceiling } => (*handle, NAMESPACE_BINDING_TREE, Some(*descendant_ceiling)),
                NamespaceSource::Slot(handle) => (*handle, NAMESPACE_BINDING_SLOT, None),
                NamespaceSource::Directory => (HandleID(0), NAMESPACE_BINDING_DIRECTORY, None),
            };
            let record_len = NAMESPACE_BINDING_HEADER_LEN + path.len() + usize::from(descendant_ceiling.is_some());
            if record_len > NAMESPACE_BINDINGS_MAX_BYTES - bytes.len() {
                return Err(Error::from(SysError::InvalidArgument));
            }

            bytes.try_reserve(record_len).map_err(|_| Error::from(SysError::OutOfMemory))?;
            bytes.extend_from_slice(&(source.0 as u64).to_le_bytes());
            bytes.push(kind);
            bytes.push(binding.ceiling.0);
            bytes.extend_from_slice(&path_len.to_le_bytes());
            if let Some(ceiling) = descendant_ceiling {
                bytes.push(ceiling.0);
                descendants = descendants | ceiling;
            }
            descendants = descendants | binding.ceiling;
            bytes.extend_from_slice(path);
        }

        let invocation =
            Invocation::ProcessManager(ProcManOp::CreateNamespace { bindings_ptr: bytes.as_ptr() as usize, bindings_len: bytes.len() });

        let id = sys_invoke(manager, &invocation).map_err(Error::from)?;
        Ok(Self(HandleID(id), descendants))
    }

    pub fn handle(&self) -> HandleID { self.0 }

    pub fn descendant_ceiling(&self) -> AccessRights { self.1 }
}

impl Drop for Namespace {
    fn drop(&mut self) { let _ = sys_close(self.0); }
}
