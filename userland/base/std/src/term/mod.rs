use vespertine_abi::app::termios::*;
pub use vpacket::terminal as control;
use control::*;
use vespertine_abi::tag::{CAP_APP_TERM_REPLY, CAP_APP_TERM_REQUEST};
use vrt::mutex::Mutex;
use crate::socket::Socket;
use crate::{
    Error,
    ErrorKind,
    env,
};

static NEXT_ID: Mutex<u32> = Mutex::new(1);

fn call<T>(operation: u32, arguments: &[u8], decode: impl FnOnce(&[u8]) -> Result<T, vpacket::Error>) -> Result<T, Error> {
    let missing = || Error {
        kind: ErrorKind::NotFound,
        message: "Terminal control capability missing".into(),
    };
    let requests = Socket::borrow_handle(env::capability(CAP_APP_TERM_REQUEST).ok_or_else(missing)?.id);
    let replies = Socket::borrow_handle(env::capability(CAP_APP_TERM_REPLY).ok_or_else(missing)?.id);
    let mut next_id = NEXT_ID.lock();

    exchange(
        &replies, &mut next_id,
        |packet| requests.publish_packet(packet, false),
        operation, arguments, decode,
    )
}

pub fn get_terminfo() -> Result<Termios, Error> {
    call(GET_TERMIOS, &[], decode_termios)
}

pub fn set_terminfo(term: Termios) -> Result<(), Error> {
    call(SET_TERMIOS, &encode_termios(&term), decode_ack)
}

pub fn get_termsize() -> Result<(usize, usize), Error> {
    let size = call(GET_WINSIZE, &[], decode_winsize)?;
    Ok((usize::from(size.ws_row), usize::from(size.ws_col)))
}

pub fn get_term_cursor_position() -> Result<(usize, usize), Error> {
    call(GET_CURSOR, &[], decode_cursor)
}

pub fn clear_term_screen() -> Result<(), Error> {
    call(CLEAR, &[], decode_ack)
}

pub fn set_raw_mode() -> Result<(), Error> {
    let mut t = get_terminfo()?;
    t.c_iflag &= !(IGNBRK | BRKINT | PARMRK | ISTRIP | INLCR | IGNCR | ICRNL | IXON);
    t.c_oflag &= !OPOST;
    t.c_lflag &= !(ECHO | ECHONL | ICANON | ISIG);
    t.c_cflag &= !(CSIZE | PARENB);
    t.c_cflag |= CS8;
    set_terminfo(t)
}

pub fn disable_signals() -> Result<(), Error> {
    let mut t = get_terminfo()?;
    t.c_lflag &= !ISIG;
    set_terminfo(t)
}

pub fn enable_signals() -> Result<(), Error> {
    let mut t = get_terminfo()?;
    t.c_lflag |= ISIG;
    set_terminfo(t)
}

pub fn check_raw_mode() -> Result<bool, Error> {
    let def = Termios::default();
    let t = get_terminfo()?;
    if t != def {
        return Ok(true);
    } else {
        return Ok(false);
    };
}

pub fn unset_raw_mode() -> Result<(), Error> {
    let t = Termios::default();
    set_terminfo(t)?;
    Ok(())
}
