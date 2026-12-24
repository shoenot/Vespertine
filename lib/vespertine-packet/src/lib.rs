#![no_std]
extern crate alloc;

mod error;

pub mod io;
pub mod launcher;
pub mod packet;
pub mod payload;
pub mod terminal;
pub mod volume;

pub use error::{
    Error,
    ErrorKind,
};
