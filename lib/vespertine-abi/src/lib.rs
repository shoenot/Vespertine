#![no_std]
#![no_main]
pub mod app;
pub mod op;
pub mod packet;
pub mod tag;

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
pub use log::*;

mod io;
pub use io::IoCompletion;

mod wire;
pub use wire::*;

mod system;
pub use system::*;

mod volume;
pub use volume::*;

mod execute;
pub use execute::*;

#[repr(transparent)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct HandleID(pub usize);

impl HandleID {
    pub const NONE: Self = Self(usize::MAX);
    pub const LOCAL: Self = Self(usize::MAX - 1);
}
