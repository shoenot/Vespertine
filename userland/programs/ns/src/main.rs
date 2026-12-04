#![no_std]
#![no_main]
mod info;
mod create;
mod delete;
mod perm;
mod common;
mod transfer;
mod file_tree;
mod chown;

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

    match run(&mut out) {
        Ok(true) => return,
        Ok(false) => {},
        Err(error) => {
            let message = error.to_string();
            let _ = out.send(PacketRef::new(KIND_ERROR, message.as_bytes()));
        },
    }

    let _ = vsys::sys_close(env::sink());
    vsys::sys_terminate(1);
}

fn run(out: &mut PacketOutput<Socket>) -> Result<bool, Error> {
    let argv = env::args();
    let Some((command, args)) = argv.get(1..).and_then(|args| args.split_first()) else {
        return Err(Error::invalid_argument(HELP.into()));
    };

    match command.as_str() {
        "list" => info::list(out, args).map(|_| true),
        "stat" => info::ns_stat(out, args).map(|_| true),
        "mkdir" => create::mkdir(out, args).map(|_| true),
        "touch" => create::touch(out, args).map(|_| true),
        "delete" => delete::delete(out, args),
        "perm" => perm::change_permissions(out, args),
        "rename" => transfer::transfer(out, args, transfer::Transfer::Rename),
        "move" => transfer::transfer(out, args, transfer::Transfer::Move),
        "copy" => transfer::transfer(out, args, transfer::Transfer::Copy),
        "chown" => chown::chown(out, args),
        "help" | "--help" | "-h" => out.emit_text(HELP).map(|_| true),
        _ => Err(Error::invalid_argument(HELP.into())),
    }
}
