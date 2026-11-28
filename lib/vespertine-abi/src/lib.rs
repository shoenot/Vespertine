#![no_std]
#![no_main]
pub mod app;
mod bitwise;
pub mod op;
pub mod protocol;
pub mod tag;
pub mod typed;

pub use common::define_bitflags;
pub use op::*;

mod invocations;
pub use invocations::*;

mod process;
pub use process::*;

mod access_rights;
pub use access_rights::*;

mod capabilities;
pub use capabilities::*;

mod signals;
pub use signals::*;

mod user;
pub use user::*;

mod stat;
pub use stat::*;

mod syscall;
pub use syscall::SysError;

pub mod key;

mod log;
pub use log::LogLevel;

mod io;
pub use io::IoCompletion;

mod wire;
pub use wire::*;

#[repr(transparent)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct HandleID(pub usize);
