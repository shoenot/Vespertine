use core::str::Utf8Error;
use core::{
    fmt,
    ptr,
};

use hal::usercopy::{
    copy_from_user,
    copy_to_user,
    valid_user_range,
};
use vespertine_abi::{
    HandleID,
    MAX_EXTRA_HANDLES,
};

use crate::executor::waiter::{
    Terminating,
    TerminationToken,
    interruptible_wait,
};
use crate::memory::vmm::VmError;
use crate::object::HandleEntry;
use crate::sched::ThreadError;

pub(crate) mod output;

/// Argument handles an invocation declares with #[handle], resolved and checked at syscall entry.
pub struct ResolvedHandles {
    items: [Option<(HandleID, HandleEntry)>; MAX_EXTRA_HANDLES],
}

impl ResolvedHandles {
    pub const fn new() -> Self { Self { items: [const { None }; MAX_EXTRA_HANDLES] } }

    pub(crate) fn insert(&mut self, id: HandleID, entry: HandleEntry) {
        let slot = self.items.iter_mut().find(|slot| slot.is_none()).expect("more argument handles than MAX_EXTRA_HANDLES");
        *slot = Some((id, entry));
    }

    fn get(&self, id: HandleID) -> Option<&HandleEntry> {
        self.items.iter().flatten().find(|(handle, _)| *handle == id).map(|(_, entry)| entry)
    }
}

#[derive(Clone, Copy)]
pub struct InvokeContext<'a> {
    termination: Option<&'a TerminationToken>,
    user_pointers: bool,
    handles: Option<&'a ResolvedHandles>,
}

impl<'a> InvokeContext<'a> {
    pub fn for_thread(token: &'a TerminationToken) -> Self { Self { termination: Some(token), user_pointers: true, handles: None } }

    pub fn kernel() -> Self { Self { termination: None, user_pointers: false, handles: None } }

    pub(crate) fn with_handles<'b>(self, handles: &'b ResolvedHandles) -> InvokeContext<'b>
    where
        'a: 'b,
    {
        InvokeContext { termination: self.termination, user_pointers: self.user_pointers, handles: Some(handles) }
    }

    /// An argument handle checked at syscall entry. Fails unless the op declares it with #[handle].
    pub(crate) fn handle(&self, id: HandleID) -> Result<&'a HandleEntry, InvocationError> {
        self.handles.and_then(|handles| handles.get(id)).ok_or(InvocationError::InvalidHandle)
    }

    pub async fn wait<T, F>(self, future: F) -> Result<T, InvocationError>
    where
        F: Future<Output = Result<T, InvocationError>>,
    {
        match self.termination {
            Some(token) => interruptible_wait(token, future).await?,
            None => future.await,
        }
    }

    pub(crate) fn with_kernel_buffers(self) -> Self { Self { user_pointers: false, ..self } }

    pub(crate) fn validate_buffer(self, addr: usize, len: usize) -> Result<(), InvocationError> {
        if self.user_pointers && !valid_user_range(addr, len) {
            return Err(InvocationError::InvalidPointer);
        }
        Ok(())
    }

    pub unsafe fn read_buffer(self, src: usize, dst: &mut [u8]) -> Result<(), InvocationError> {
        if dst.is_empty() {
            return Ok(());
        };
        self.validate_buffer(src, dst.len())?;
        if self.user_pointers {
            if !copy_from_user(dst.as_mut_ptr(), src as *const u8, dst.len()) {
                return Err(InvocationError::InvalidPointer);
            }
        } else {
            unsafe {
                ptr::copy_nonoverlapping(src as *const u8, dst.as_mut_ptr(), dst.len());
            }
        }
        Ok(())
    }

    pub unsafe fn write_buffer(self, dst: usize, src: &[u8]) -> Result<(), InvocationError> {
        if src.is_empty() {
            return Ok(());
        };
        self.validate_buffer(dst, src.len())?;
        if self.user_pointers {
            if !copy_to_user(dst as *mut u8, src.as_ptr(), src.len()) {
                return Err(InvocationError::InvalidPointer);
            }
        } else {
            unsafe {
                ptr::copy_nonoverlapping(src.as_ptr(), dst as *mut u8, src.len());
            }
        }
        Ok(())
    }

    pub(crate) fn check_termination(self) -> Result<(), InvocationError> {
        if self.termination.is_some_and(|token| token.is_requested()) {
            return Err(InvocationError::Terminating);
        }
        Ok(())
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum InvocationError {
    AccessDenied,
    InvalidHandle,
    InvalidArgument,
    InvalidPointer,
    UnsupportedOperation,
    PathNotFound,
    BufferFull,
    OutOfMemory,
    WouldBlock,
    PoolExhausted,
    NameTooLong,
    InvalidEncoding,
    NotMapped,
    ThreadSpawnFail,
    NotFound,
    Io,
    NoSpace,
    Terminating,
    BrokenPipe,
    IsDirectory,
    DirectoryNotEmpty,
    NotDirectory,
    CrossDeviceLink,
    SymlinkLoop,
    TypeMismatch,
    StalePrecondition,
    TextBusy,
    NotExecutable,
    ResourceBusy,
    TimedOut,
    AlreadyExists,
}

impl fmt::Display for InvocationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AccessDenied => write!(f, "INVOCATION ERROR: Access denied."),
            Self::InvalidHandle => write!(f, "INVOCATION ERROR: Invalid handle."),
            Self::InvalidArgument => write!(f, "INVOCATION ERROR: Invalid argument"),
            Self::InvalidPointer => write!(f, "INVOCATION ERROR: Invalid pointer"),
            Self::UnsupportedOperation => write!(f, "INVOCATION ERROR: Unsupported operation."),
            Self::BufferFull => write!(f, "INVOCATION ERROR: Buffer full."),
            Self::PathNotFound => write!(f, "INVOCATION ERROR: Path not found."),
            Self::OutOfMemory => write!(f, "INVOCATION ERROR: Out of memory."),
            Self::WouldBlock => write!(f, "INVOCATION ERROR: Would block."),
            Self::PoolExhausted => write!(f, "INVOCATION ERROR: Pool exhausted."),
            Self::NameTooLong => write!(f, "INVOCATION ERROR: Name too long."),
            Self::InvalidEncoding => write!(f, "INVOCATION ERROR: Invalid encoding."),
            Self::NotMapped => write!(f, "INVOCATION ERROR: Not mapped."),
            Self::ThreadSpawnFail => write!(f, "INVOCATION ERROR: Failed to spawn thread."),
            Self::NotFound => write!(f, "INVOCATION ERROR: Not found."),
            Self::Io => write!(f, "INVOCATION ERROR: I/O error."),
            Self::NoSpace => write!(f, "INVOCATION ERROR: No space."),
            Self::Terminating => write!(f, "INVOCATION ERROR: Calling thread is terminating."),
            Self::BrokenPipe => write!(f, "INVOCATION ERROR: Broken pipe."),
            Self::IsDirectory => write!(f, "INVOCATION ERROR: Object is a directory."),
            Self::DirectoryNotEmpty => write!(f, "INVOCATION ERROR: Directory is not empty."),
            Self::NotDirectory => write!(f, "INVOCATION ERROR: Object is not a directory."),
            Self::SymlinkLoop => write!(f, "INVOCATION ERROR: Symbolic link refused or too many links."),
            Self::CrossDeviceLink => write!(f, "INVOCATION ERROR: Operation crosses filesystem boundaries."),
            Self::TypeMismatch => write!(f, "INVOCATION ERROR: Type mismatch."),
            Self::StalePrecondition => write!(f, "INVOCATION ERROR: Filesystem mutation precondition changed."),
            Self::TextBusy => write!(f, "INVOCATION ERROR: File is being executed."),
            Self::NotExecutable => write!(f, "INVOCATION ERROR: File cannot be executed."),
            Self::ResourceBusy => write!(f, "INVOCATION ERROR: Resource is busy."),
            Self::TimedOut => write!(f, "INVOCATION ERROR: Timed out."),
            Self::AlreadyExists => write!(f, "INVOCATION ERROR: Already exists.")
        }
    }
}

impl From<Utf8Error> for InvocationError {
    fn from(_: Utf8Error) -> Self { InvocationError::InvalidArgument }
}

impl From<VmError> for InvocationError {
    fn from(value: VmError) -> Self {
        match value {
            VmError::AccessDenied => Self::AccessDenied,
            VmError::OutOfMemory => Self::OutOfMemory,
            _ => Self::InvalidArgument,
        }
    }
}

impl From<ThreadError> for InvocationError {
    fn from(value: ThreadError) -> Self {
        match value {
            ThreadError::AllocationFailed => Self::OutOfMemory,
            ThreadError::SpawnAllocationError(_) => Self::ThreadSpawnFail,
        }
    }
}

impl From<Terminating> for InvocationError {
    fn from(_value: Terminating) -> Self { Self::Terminating }
}
