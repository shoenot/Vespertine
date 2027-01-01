#![no_std]
#![no_main]
#![feature(offset_of_enum)]
pub use vespertine_abi_derive::{
    Invoke,
    Wire,
};

mod wire_field;
pub use wire_field::*;

pub mod app;
pub mod op;
pub mod packet;
pub mod tag;

pub use op::*;
pub use vespertine_common::bitflags;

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

mod system;
pub use system::*;

mod volume;
pub use volume::*;

mod execute;
pub use execute::*;

mod describe;
pub use describe::*;

mod device;
pub use device::*;

mod block;
pub use block::*;

#[repr(transparent)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct HandleID(pub usize);

impl HandleID {
    pub const NONE: Self = Self(u64::MAX as usize);
    pub const LOCAL: Self = Self(u64::MAX as usize - 1);
}
