mod asyncio;
pub use asyncio::*;
use vstd::Error;

pub fn run_all() -> Result<(), Error> {
    asyncio::async_write_read()?;
    Ok(())
}

#[cfg(feature = "host-diagnostics")]
pub fn interrupt_probe() -> Result<(), Error> {
    use vstd::{Read, Write, env, socket::Socket};

    Socket::borrow_handle(env::sink()).write_all(b"R")?;
    let mut byte = [0];
    Socket::borrow_handle(env::source()).read_exact(&mut byte)?;
    Err(Error::unknown("interrupt probe received unexpected input".into()))
}
