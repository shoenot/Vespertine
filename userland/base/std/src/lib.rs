#![feature(nonpoison_mutex, nonpoison_rwlock, sync_nonpoison, vespertine_ext, dirfd)]

pub mod env;
mod error;
pub mod fs;
pub use error::*;
pub mod exec;
pub use exec::*;
pub mod auth;
pub mod device;
pub mod event;
pub mod fb;
pub mod interrupt;
pub mod launch_adapter;
pub mod launcher;
pub mod log;
pub mod net;
pub mod notifications;
pub mod packet;
pub mod port;
pub mod portal;
pub mod prelude;
pub mod proc;
pub mod ready;
pub mod system;
pub mod task_group;
pub mod term;
pub mod time;
pub mod typed;
pub mod vmo;
pub mod volume;
pub mod vreg;

pub mod socket {
    pub use vespertine_base::{
        Socket,
        SocketTryReader,
        SocketTryWriter,
    };
}
pub use vespertine_base::{
    Handle,
    HandleReader,
    HandleWriter,
};
pub use vpacket::io::{
    Read,
    Write,
};

pub type StdResult<T, E = Error> = core::result::Result<T, E>;
