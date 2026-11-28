#![no_std]
#![no_main]

extern crate alloc;

mod tests;

use vespertine_abi::ProcessInitPackage;
use vstd::Error;
use vstd::env;

#[vapp::main]
fn main(_pkg: &ProcessInitPackage) -> Result<(), Error> {
    let args = env::args();

    let Some(command) = args.get(1) else {
        return Err(Error::invalid_argument("please specify a test to run".into()));
    };

    match command.as_str() {
        "asyncio" => tests::async_write_read()?,
        "all" => tests::run_all()?,
        #[cfg(feature = "host-diagnostics")]
        "interrupt" => tests::interrupt_probe()?,
        _ => Err(Error::invalid_argument("not a valid test".into()))?,
    }

    Ok(())
}
