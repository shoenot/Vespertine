use core::slice;

use crate::{
    AccessRights,
    CapabilityGrant,
    HandleID,
    PROC_NAME_LEN_MAX,
    UserID,
};

pub const AT_VESPERTINE_INITPKG: usize = 0x6fff_0001;

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct ProcessInitPackage {
    pub root_handle: HandleID,
    pub self_handle: HandleID,
    pub source_handle: HandleID,
    pub sink_handle: HandleID,
    pub report_handle: HandleID,
    pub memory_pool_handle: HandleID,
    pub cwd_handle: HandleID,

    pub capabilities_ptr: *const CapabilityGrant,
    pub capabilities_len: usize,

    pub argc: usize,
    pub argv: *const *const u8,
    pub envp: *const *const u8,

    pub root_rights: AccessRights,
    pub root_descendant_rights: AccessRights,
    pub cwd_rights: AccessRights,
    pub cwd_descendant_rights: AccessRights,

    pub startup_ptr: *const u8,
    pub startup_len: usize,
    pub notifications_handle: HandleID,
    pub task_group_handle: HandleID,
    pub exec_path: *const u8,
}

pub const TASK_GROUP_SLOT: HandleID = HandleID(7);

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct TaskGroupInfo {
    pub id: usize,
    pub leader: usize, // first member's pid
    pub members: usize,
}

impl ProcessInitPackage {
    pub fn capabilities(&self) -> &[CapabilityGrant] { unsafe { slice::from_raw_parts(self.capabilities_ptr, self.capabilities_len) } }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProcState {
    Running = 0,
    Terminating = 1,
    Terminated = 2,
    Suspended = 3,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProcTermReason {
    None = 0,
    Exited = 1,
    Terminated = 2,
    Faulted = 3,
    TerminatedBySignal = 4,
    Aborted = 5,
}

pub const PROC_FAULT_PAGE: u32 = 1;
pub const PROC_FAULT_GENERAL_PROTECTION: u32 = 2;
pub const PROC_FAULT_INVALID_OPCODE: u32 = 3;
pub const PROC_FAULT_GUARD_PAGE: u32 = 4;

#[repr(C)]
#[derive(Clone, Debug)]
pub struct ProcInfo {
    pub pid: usize,
    pub user: UserID,

    pub name_len: u16,
    pub reserved: u16,
    pub name: [u8; PROC_NAME_LEN_MAX],

    pub state: ProcState,
    pub active_threads: usize,
    pub memory_usage: usize,

    pub term_reason: ProcTermReason,
    pub term_code: u32,
    pub term_detail: usize,
}

impl ProcInfo {
    pub fn zeroed() -> Self {
        Self {
            pid: 0,
            user: UserID(0),

            name_len: 0,
            reserved: 0,
            name: [0; PROC_NAME_LEN_MAX],

            state: ProcState::Running,
            active_threads: 0,
            memory_usage: 0,

            term_reason: ProcTermReason::None,
            term_code: 0,
            term_detail: 0,
        }
    }

    pub fn name(&self) -> &str {
        let len = core::cmp::min(self.name_len as usize, self.name.len());
        core::str::from_utf8(&self.name[..len]).unwrap_or("")
    }

    pub fn set_name(&mut self, value: &str) {
        let len = core::cmp::min(value.len(), self.name.len());

        self.name_len = len as u16;
        self.name[..len].copy_from_slice(&value.as_bytes()[..len]);
    }

    pub fn fault_name(&self) -> &'static str {
        match self.term_code {
            PROC_FAULT_PAGE => "page fault",
            PROC_FAULT_GENERAL_PROTECTION => "general protection fault",
            PROC_FAULT_INVALID_OPCODE => "invalid_opcode",
            PROC_FAULT_GUARD_PAGE => "guard page hit, likely stack overflow",
            _ => "unknown fault",
        }
    }

    pub fn successful(&self) -> bool { self.term_reason == ProcTermReason::Exited && self.term_code == 0 }

    pub fn status_code(&self) -> u32 {
        match self.term_reason {
            ProcTermReason::None => 0,
            ProcTermReason::Exited => self.term_code,
            ProcTermReason::Terminated => 128 + self.term_code,
            ProcTermReason::Faulted => 128,
            ProcTermReason::TerminatedBySignal => 128 + self.term_code,
            ProcTermReason::Aborted => 128,
        }
    }

    pub fn short_status(&self) -> &'static str {
        match self.term_reason {
            ProcTermReason::None => "running",
            ProcTermReason::Exited => {
                if self.term_code == 0 {
                    "ok"
                } else {
                    "exited"
                }
            },
            ProcTermReason::Terminated => "terminated",
            ProcTermReason::Faulted => "faulted",
            ProcTermReason::TerminatedBySignal => "terminated by signal",
            ProcTermReason::Aborted => "aborted",
        }
    }
}

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProcSignal {
    // end now, never delivered to proc
    Kill = 1,
    // cancel current activity
    Interrupt = 2,
    // shut down request
    Terminate = 3,
    // the terminal went away
    Hangup = 4,
    // quit from the terminal
    Quit = 5,
    // a child process ended
    ChildExited = 6,
    // the terminal size changed
    WindowChanged = 7,
}

impl ProcSignal {
    pub const KINDS: [Self; 7] =
        [Self::Kill, Self::Interrupt, Self::Terminate, Self::Hangup, Self::Quit, Self::ChildExited, Self::WindowChanged];

    pub const fn from_raw(code: u32) -> Option<Self> {
        match code {
            1 => Some(Self::Kill),
            2 => Some(Self::Interrupt),
            3 => Some(Self::Terminate),
            4 => Some(Self::Hangup),
            5 => Some(Self::Quit),
            6 => Some(Self::ChildExited),
            7 => Some(Self::WindowChanged),
            _ => None,
        }
    }

    pub const fn bit(self) -> u64 { 1 << self as u32 }

    pub const fn ignored_by_default(self) -> bool { matches!(self, Self::ChildExited | Self::WindowChanged) }

    pub const fn name(&self) -> &'static str {
        match self {
            Self::Kill => "Kill",
            Self::Interrupt => "Interrupt",
            Self::Terminate => "Terminate",
            Self::Hangup => "Hangup",
            Self::Quit => "Quit",
            Self::ChildExited => "ChildExited",
            Self::WindowChanged => "WindowChanged",
        }
    }
}

#[repr(transparent)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ProcSignalSet(u64);

impl ProcSignalSet {
    pub const EMPTY: Self = Self(0);

    pub const ALL: Self = {
        let mut bits = 0;
        let mut index = 0;
        while index < ProcSignal::KINDS.len() {
            bits |= ProcSignal::KINDS[index].bit();
            index += 1;
        }
        Self(bits)
    };

    pub const fn from_bits_truncate(bits: u64) -> Self { Self(bits & Self::ALL.0) }

    pub const fn bits(self) -> u64 { self.0 }

    pub const fn of(signal: ProcSignal) -> Self { Self(signal.bit()) }

    pub const fn with(self, signal: ProcSignal) -> Self { Self(self.0 | signal.bit()) }

    pub const fn without(self, signal: ProcSignal) -> Self { Self(self.0 & !signal.bit()) }

    pub const fn contains(self, signal: ProcSignal) -> bool { self.0 & signal.bit() != 0 }

    pub const fn intersection(self, other: Self) -> Self { Self(self.0 & other.0) }

    pub const fn is_empty(self) -> bool { self.0 == 0 }

    pub fn iter(self) -> impl Iterator<Item = ProcSignal> { ProcSignal::KINDS.into_iter().filter(move |signal| self.contains(*signal)) }
}
