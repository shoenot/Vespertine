#![feature(vespertine_ext, dirfd, open_options_nofollow)]
mod chown;
mod common;
mod create;
mod delete;
mod file_tree;
mod info;
mod perm;
mod transfer;

use std::process::ExitCode;
use vespertine_abi::packet::KIND_ERROR;
use vstd::packet::{
    PacketOutput,
    PacketRef,
};
use vstd::prelude::*;

const HELP: &str = "\
Work with files and directories.

Usage: ns <command> [options] [arguments]

  list [-a] [path]                           List a directory, by default the current one
  stat <path>                                Show the details of one file or directory
  mkdir <path>...                            Create directories
  touch <file>...                            Create files, or update their modified time
  link [--hard] <target> <path>              Create a symbolic link, or a hard link to a file
  rename <source> <new-path>                 Rename, replacing an existing file
  move <source> <destination>                Move to a new path or into a directory
  copy <file> <destination>                  Copy a file without replacing an existing one
  delete [-r] <path>...                      Delete files, links and empty directories
  perm [-r] <mode> <who>:<rights> <path>...  Change what the owner or others can do
  chown [-r] [-i] <owner> <path>...          Change who owns files

Options:
  -a                    list: include names that start with a dot
  -r, --recursive       delete: also delete everything inside directories
                        perm, chown: change the regular files inside directories
  -i                    chown: <owner> is a numeric user ID
      --hard            link: create a hard link
  -h, --help            Show this help, or the usage of one command

Permission modes:
  -a, --add             Add the rights to the ones already there
  -u, --unadd           Take the rights away
  -s, --set             Replace the rights

Examples:
  ns link notes.txt latest
  ns perm -a others:read notes.txt
  ns perm -r -s others:none private
  ns delete -r build";

fn main() -> ExitCode {
    let mut out = PacketOutput::stdout();

    match run(&mut out) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(error) => {
            let message = error.to_string();
            let _ = out.send(PacketRef::new(KIND_ERROR, message.as_bytes()));
            ExitCode::FAILURE
        },
    }
}

fn run(out: &mut PacketOutput) -> Result<bool, Error> {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let Some((command, args)) = argv.split_first() else {
        return Err(Error::invalid_argument(HELP.into()));
    };

    match command.as_str() {
        "list" => info::list(out, args).map(|_| true),
        "link" => create::link(out, args).map(|_| true),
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
        _ => Err(Error::invalid_argument(format!("unknown command {command:?}, try 'ns help'"))),
    }
}
