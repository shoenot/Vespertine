#![no_std]
#![no_main]
mod command;

extern crate alloc;
use vespertine_abi::packet::KIND_ERROR;
use vstd::packet::{
    PacketOutput,
    PacketRef,
    Presentation,
};
use vstd::prelude::*;

const HELP: &str = "\
usage: ns <command> [args...]
commands: list, stat, mkdir, touch, delete";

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
    let Some((command, args)) = argv.get(1..).and_then(|args| args.split_first()) else {
        return Err(Error::invalid_argument(HELP.into()));
    };

    match command.as_str() {
        "list" => command::list(out, args),
        "stat" => command::ns_stat(out, args),
        "mkdir" => command::mkdir(out, args),
        "touch" => command::touch(out, args),
        "delete" => command::delete(out, args),
        "help" | "--help" | "-h" => out.emit_text(HELP),
        _ => Err(Error::invalid_argument(HELP.into())),
    }
}
