use alloc::collections::btree_map::BTreeMap;

use vespertine_abi::{
    ProcSignal,
    ProcTermReason,
};
use vstd::fs::{open_directory_from, resolve_from};
use vstd::launcher::{Place, cwd_rights};
use vstd::prelude::*;
use vsys::sys_close;

use crate::sys::ShellResult;
use crate::sys::foreground::Foreground;

pub struct ShellContext {
    cwd: PathBuf,
    place: Place,
    environment: BTreeMap<String, String>,
    pub foreground: Foreground,
    pub last_result: ShellResult,
}

impl ShellContext {
    pub fn new(foreground: Foreground) -> Self {
        Self { 
            cwd: PathBuf::root(), 
            place: Place::cwd(),
            environment: BTreeMap::new(), 
            foreground, 
            last_result: ShellResult::None }
    }

    pub fn cwd(&self) -> &PathBuf { &self.cwd }

    pub fn cwd_handle(&self) -> HandleID { self.place.handle }

    pub fn cwd_place(&self) -> Place { self.place }

    pub fn change_dir(&mut self, path: PathBuf) -> Result<(), Error> {
        let ceiling = env::root_descendant_rights();
        let read = AccessRights::READ | AccessRights::TRAVERSE | AccessRights::LIST;
        let mut opened = Err(Error::access_denied("no delegable rights".into()));
        for below in [ceiling, ceiling & read, AccessRights::new()] {
            opened = open_directory_from(&path.as_path(), env::root(), self.place.handle, cwd_rights(below), below)
                .map(|handle| (handle, below));
            match &opened {
                Err(error) if error.kind == ErrorKind::AccessDenied => continue,
                _ => break,
            }
        }
        let (handle, below) = opened?;
        let new_display_path = self.cwd.join(&path.as_path());

        if self.place.handle != env::cwd() {
            let _ = sys_close(self.place.handle);
        }

        self.place = Place { handle, rights: cwd_rights(below), below };
        self.cwd = new_display_path;
        Ok(())
    }

    pub fn status(&self) -> String {
        match self.last_result.clone() {
            ShellResult::Launched(info) => {
                if info.successful() {
                    "(0)".into()
                } else {
                    format!("({}: {})", info.status_code(), info.short_status())
                }
            },
            ShellResult::None => format!(""),
            _ => format!("(err)"),
        }
    }

    pub fn last_details(&self) -> String {
        match self.last_result.clone() {
            ShellResult::Launched(info) => match info.term_reason {
                ProcTermReason::None => format!(
                    "pid: {}, state: {:?}, threads: {}, memory: {} bytes",
                    info.pid, info.state, info.active_threads, info.memory_usage
                ),
                ProcTermReason::Exited => format!("pid: {}, exited with code {}", info.pid, info.term_code),
                ProcTermReason::Terminated => format!("pid: {}, terminated with reason {}", info.pid, info.term_code),
                ProcTermReason::Faulted => format!("pid: {}, faulted: {}, detail: {:#x}", info.pid, info.fault_name(), info.term_detail),
                ProcTermReason::TerminatedBySignal => {
                    let signal = ProcSignal::from_raw(info.term_code).map(|signal| signal.name()).unwrap_or("unknown signal");
                    format!("pid: {} terminated by {} ({}) from pid {}", info.pid, signal, info.term_code, info.term_detail)
                },
                ProcTermReason::Aborted => format!("pid: {}, aborted (code {})", info.pid, info.term_code),
            },
            _ => format!(""),
        }
    }

    pub fn last_success(&self) -> bool {
        match self.last_result.clone() {
            ShellResult::Launched(info) => info.successful(),
            ShellResult::None => true,
            _ => false,
        }
    }
}
