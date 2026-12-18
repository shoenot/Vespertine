use vespertine_abi::app::termios::{
    Termios,
    WinSize,
};
use vespertine_abi::{
    HandleID,
    SysError,
};
use vpacket::terminal::*;

use crate::Status;
use crate::service::{
    BorrowedSocket,
    TransportError,
};

fn call<T>(
    tx: usize,
    rx: usize,
    next_id: &mut u32,
    op: u32,
    args: &[u8],
    decode: impl FnOnce(&[u8]) -> Result<T, vpacket::Error>,
) -> Result<T, SysError> {
    exchange(
        &BorrowedSocket(HandleID(rx)),
        next_id,
        |packet| {
            vsys::sys_publish_packet(HandleID(tx), packet.kind, 0, 0, 0, packet.payload.as_ptr() as usize, packet.payload.len())
                .map(|_| ())
                .map_err(TransportError)
        },
        op,
        args,
        decode,
    )
    .map_err(|error| error.0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn vespertine_tcgetattr(tx: usize, rx: usize, next: *mut u32, out: *mut Termios) -> Status {
    if next.is_null() || !next.is_aligned() || out.is_null() || !out.is_aligned() {
        return SysError::InvalidPointer as u32;
    }
    match call(tx, rx, unsafe { &mut *next }, GET_TERMIOS, &[], decode_termios) {
        Ok(value) => {
            unsafe { out.write(value) };
            SysError::Success as u32
        },
        Err(error) => error as u32,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn vespertine_tcsetattr(tx: usize, rx: usize, next: *mut u32, term: *const Termios) -> Status {
    if next.is_null() || !next.is_aligned() || term.is_null() || !term.is_aligned() {
        return SysError::InvalidPointer as u32;
    }
    let args = encode_termios(unsafe { &*term });
    match call(tx, rx, unsafe { &mut *next }, SET_TERMIOS, &args, decode_ack) {
        Ok(()) => SysError::Success as u32,
        Err(error) => error as u32,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn vespertine_tcgetwinsize(tx: usize, rx: usize, next: *mut u32, out: *mut WinSize) -> Status {
    if next.is_null() || !next.is_aligned() || out.is_null() || !out.is_aligned() {
        return SysError::InvalidPointer as u32;
    }
    match call(tx, rx, unsafe { &mut *next }, GET_WINSIZE, &[], decode_winsize) {
        Ok(value) => {
            unsafe { out.write(value) };
            SysError::Success as u32
        },
        Err(error) => error as u32,
    }
}
