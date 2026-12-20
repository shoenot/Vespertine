#![no_std]
#![no_main]

pub mod env;
mod error;
pub mod fs;
mod io;
mod path;
pub mod socket;
pub use error::*;
pub use io::*;
pub mod exec;
pub use exec::*;
pub mod auth;
pub mod builtin;
pub mod device;
pub mod fb;
pub mod interrupt;
pub mod launch_adapter;
pub mod launcher;
pub mod log;
pub mod misc;
pub mod notifications;
pub mod packet;
pub mod payload;
pub mod port;
pub mod portal;
pub mod prelude;
pub mod proc;
pub mod ready;
pub mod sync;
pub mod system;
pub mod task_group;
pub mod term;
pub mod time;
pub mod typed;
pub mod volume;
pub mod vreg;
pub mod vmo;

pub type StdResult<T, E = Error> = core::result::Result<T, E>;
