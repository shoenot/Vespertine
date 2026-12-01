#![no_std]
#![no_main]

extern crate alloc;

mod command;

use vespertine_abi::packet::KIND_ERROR;
use vstd::packet::{
    PacketOutput,
    PacketRef,
    Presentation,
};
use vstd::prelude::*;

const HELP: &str = "usage: sys info | sys procs";

#[vapp::main]
fn main() {
    let sink = Socket::borrow_handle(env::sink());
    let mut out = PacketOutput::new(sink, Presentation::Preserve);

    if let Err(error) = run(&mut out) {
        let message = error.to_string();
        let _ = out.send(PacketRef::new(KIND_ERROR, message.as_bytes()));
        let _ = vsys::sys_close(env::sink());
        vsys::sys_terminate(1);
    }
}

fn run(out: &mut PacketOutput<Socket>) -> Result<(), Error> {
    let argv = env::args();
    let args = argv.get(1..).unwrap_or_default();

    match args {
        [] => out.emit_text(HELP),
        [arg] if arg == "--help" || arg == "-h" => out.emit_text(HELP),

        [cmd] if cmd == "info" => command::info(out),
        [cmd] if cmd == "procs" => command::procs(out),

        [cmd, flag] if flag == "--help" || flag == "-h" => match cmd.as_str() {
            "info" => out.emit_text("usage: sys info"),
            "procs" => out.emit_text("usage: sys procs"),
            _ => Err(Error::invalid_argument(HELP.into())),
        },

        _ => Err(Error::invalid_argument(HELP.into())),
    }
}
