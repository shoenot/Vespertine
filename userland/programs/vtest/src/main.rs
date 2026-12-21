#![no_std]
#![no_main]

extern crate alloc;
use alloc::format;
mod tests;

use vespertine_abi::packet::KIND_ERROR;
use vstd::packet::{
    PacketOutput,
    PacketRef,
    Presentation,
};
use vstd::socket::Socket;
use vstd::{
    Error,
    env,
};

#[vapp::main]
fn main() {
    let sink = Socket::borrow_handle(env::sink());
    let mut out = PacketOutput::new(sink, Presentation::Preserve);

    if let Err(error) = run(&mut out) {
        let message = format!("{error}");
        let _ = out.send(PacketRef::new(KIND_ERROR, message.as_bytes()));
        let _ = vsys::sys_close(env::sink());
        vsys::sys_terminate(1);
    }
}

pub const HELP: &'static str = "available tests: all, asyncio, threads, port, posix-packet-adapter, interrupt, keyboard, threads-probe";

fn run(out: &mut PacketOutput<Socket>) -> Result<(), Error> {
    let args = env::args();
    let command = args.first().map(|arg| arg.as_str()).unwrap_or("all");

    match command {
        "help" | "--help" | "-h" => return out.emit_text(HELP),

        "all" => tests::run_all()?,
        "asyncio" => tests::async_write_read()?,
        "async" => tests::run_async_test()?,
        "link" => tests::link_test()?,
        "threads" => tests::thread_tests()?,
        "port" => tests::port_tests()?,
        "posix-packet-adapter" => tests::posix_packet_adapter_test()?,

        "interrupt" => return tests::interrupt_probe(),
        "keyboard" => return tests::keyboard_probe(),
        "threads-probe" => return tests::threads_probe(),

        _ => return Err(Error::invalid_argument("vtest needs a test to run".into())),
    }

    out.emit_text(&format!("vtest {command}: passed"))
}
