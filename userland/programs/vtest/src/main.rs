#![no_std]
#![no_main]

extern crate alloc;

mod tests;

use alloc::format;
use vespertine_abi::ProcessInitPackage;
use vstd::typed::{TypedValue, TypedWriter, write_help};
use vstd::{Error, env};

const HELP: &str = "usage: vtest [all | asyncio | threads | timed-wait]";

#[vapp::main]
fn main(_pkg: &ProcessInitPackage) -> Result<(), Error> {
    let args = env::args();
    let command = args.get(1).map(|arg| arg.as_str()).unwrap_or("all");

    match command {
        "all" => tests::run_all()?,
        "asyncio" => tests::async_write_read()?,
        "threads" => tests::thread_tests()?,
        "timed-wait" => tests::timed_wait_test()?,
        "help" | "--help" | "-h" => return write_help(HELP),
        #[cfg(feature = "host-diagnostics")]
        "interrupt" => return tests::interrupt_probe(),
        #[cfg(feature = "host-diagnostics")]
        "keyboard" => return tests::keyboard_probe(),
        #[cfg(feature = "host-diagnostics")]
        "threads-probe" => return tests::threads_probe(),
        _ => return Err(Error::invalid_argument(HELP.into())),
    }

    let out = TypedWriter::out();
    out.value(&TypedValue::String(format!("vtest {command}: passed")))?;
    out.stream_end()
}
