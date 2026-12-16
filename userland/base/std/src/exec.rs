pub use crate::launcher::{
    AsHandle,
    Exec,
    Program,
    SuspendedProcess,
};
pub use crate::vreg::LaunchTarget;

use alloc::format;

use vespertine_abi::tag::CAP_PROCMAN;
use vespertine_abi::{
    AccessRights, Delegation, HandleID, Invocation, NAMESPACE_BINDING_DIRECTORY, NAMESPACE_BINDING_HEADER_LEN, NAMESPACE_BINDING_OBJECT, NAMESPACE_BINDING_SLOT, NAMESPACE_BINDING_TREE, NAMESPACE_BINDINGS_MAX_BYTES, PROC_NAME_LEN_MAX, ProcInfo, ProcManOp, ProcOp, ProcSignal, ProcState, ProcTermReason, Signal, UserID, WaitOp
};
use vpacket::packet::record::{
    Field,
    decode_fields,
};
extern crate alloc;
use alloc::vec::Vec;

use vsys::{
    SysError, sys_close, sys_invoke, sys_send_signal
};

use crate::packet::{
    CallResult,
    ReplyReader,
    kernel_reply_error,
};
use crate::socket::Socket;
use crate::{
    Error,
    env,
};

struct ProcManager {
    handle: HandleID,
}

impl ProcManager {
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

    /// Register this process as the ChildExited recipient before the child can run.
    pub fn resume_as_child(&self) -> Result<(), Error> {
        sys_invoke(self.handle, &Invocation::Proc(ProcOp::ResumeAsChild)).map(|_| ()).map_err(Error::from)
    }

    pub fn send_signal(&self, signal: ProcSignal) -> Result<(), Error> { sys_send_signal(self.handle, signal).map_err(Error::from) }

    pub fn send_kill(&self) -> Result<(), Error> { self.send_signal(ProcSignal::Kill) }

    pub fn send_interrupt(&self) -> Result<(), Error> { self.send_signal(ProcSignal::Interrupt) }

    pub fn send_terminate(&self) -> Result<(), Error> { self.send_signal(ProcSignal::Terminate) }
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
    pub delegation: Delegation,
}

pub struct Namespace(HandleID, AccessRights);

impl Namespace {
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
            bytes.push(kind | binding.delegation.binding_bits());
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
