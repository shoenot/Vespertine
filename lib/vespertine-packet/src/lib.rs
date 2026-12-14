#![no_std]
extern crate alloc;

mod error;

pub mod packet;
pub mod payload;
pub mod terminal;
pub mod volume;

pub use error::{
    Error,
    ErrorKind,
};
pub use vespertine_io::{
    IoError,
    Read,
    Write,
};
