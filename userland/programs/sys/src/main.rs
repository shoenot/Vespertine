mod command;

use vespertine_abi::packet::KIND_ERROR;
use vstd::packet::{
    PacketOutput,
    PacketRef,
};
use vstd::prelude::*;

const HELP: &str = "usage: sys info | sys procs";

fn main() {
    let mut out = PacketOutput::stdout();

    if let Err(error) = run(&mut out) {
        let message = error.to_string();
        let _ = out.send(PacketRef::new(KIND_ERROR, message.as_bytes()));
        std::process::exit(1);
    }
}

fn run(out: &mut PacketOutput) -> Result<(), Error> {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let args = argv.as_slice();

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
