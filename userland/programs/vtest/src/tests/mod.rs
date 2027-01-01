mod threads;
pub use threads::*;
mod chunks;
pub use chunks::*;
mod port;
pub use port::*;
use vstd::Error;
mod async_test;
pub use async_test::*;
mod event;
pub use event::*;
mod ring;
pub use ring::*;
mod network;
pub use network::*;
mod process;
pub use process::*;
mod files;
pub use files::*;
mod disk;
pub use disk::*;

pub fn run_all() -> Result<(), Error> {
    threads::thread_tests()?;
    port::port_tests()?;
    event::event_test()?;
    ring::ring_test()?;
    files::files_test()?;
    Ok(())
}

pub fn interrupt_probe() -> Result<(), Error> {
    use vstd::{
        HandleReader,
        HandleWriter,
    };
    use vstd::{
        Read,
        Write,
        env,
    };

    HandleWriter::new(env::sink()).write_all(b"R")?;
    let mut byte = [0];
    HandleReader::new(env::source()).read_exact(&mut byte)?;
    Err(Error::unknown("interrupt probe received unexpected input".into()))
}

pub fn keyboard_probe() -> Result<(), Error> {
    use vespertine_abi::key::{
        KeyCode,
        KeyEvent,
        KeyState,
    };
    use vstd::{
        HandleReader,
        HandleWriter,
    };
    use vstd::{
        Read,
        Write,
        env,
    };

    let keyboard = HandleReader::new(env::source());
    HandleWriter::new(env::sink()).write_all(b"R")?;

    let mut raw = [0; size_of::<KeyEvent>()];
    for (state, character) in [(KeyState::Pressed, 'a'), (KeyState::Released, '\0')] {
        keyboard.read_exact(&mut raw)?;
        let code_offset = core::mem::offset_of!(KeyEvent, code);
        let state_offset = core::mem::offset_of!(KeyEvent, state);
        let unicode_offset = core::mem::offset_of!(KeyEvent, unicode);
        assert_eq!(&raw[code_offset..][..2], &(KeyCode::A as u16).to_ne_bytes());
        assert_eq!(raw[state_offset], state as u8);
        assert_eq!(&raw[unicode_offset..][..4], &(character as u32).to_ne_bytes());
    }
    Ok(())
}
