use std::fs::{
    File,
    Metadata,
    Permissions,
};
use std::os::vespertine::prelude::*;

use vcli::args::{
    Command,
    Opt,
};
use vstd::packet::PacketOutput;
use vstd::prelude::{
    Error,
    Socket,
};

use crate::common::{
    HELP_OPTION,
    RECURSIVE_OPTION,
};
use crate::file_tree::FileEdit;

#[derive(Clone, Copy)]
enum PermissionOp {
    Add,
    Unadd,
    Set,
}

#[derive(Clone, Copy)]
struct PermissionEdit {
    op: PermissionOp,
    /// every mode bit of the chosen class
    class: u32,
    bits: u32,
}

impl PermissionEdit {
    fn parse(op: PermissionOp, spec: &str) -> Result<Self, Error> {
        let (class, rights) =
            spec.split_once(':').ok_or_else(|| Error::invalid_argument("expected owner:<rights> or others:<rights>".into()))?;

        let class = match class {
            "owner" => 0o700,
            "others" => 0o007,
            _ => return Err(Error::invalid_argument(format!("unknown permission class {class:?}"))),
        };

        let mut bits = 0;
        if rights != "none" || !matches!(op, PermissionOp::Set) {
            for right in rights.split(',') {
                bits |= class &
                    match right {
                        "read" => 0o444,
                        "write" => 0o222,
                        "execute" => 0o111,
                        _ => return Err(Error::invalid_argument(format!("unknown file right {right:?}"))),
                    };
            }
        }

        Ok(Self { op, class, bits })
    }

    fn apply(self, mode: u32) -> u32 {
        match self.op {
            PermissionOp::Add => mode | self.bits,
            PermissionOp::Unadd => mode & !self.bits,
            PermissionOp::Set => mode & !self.class | self.bits,
        }
    }
}

pub fn change_permissions(out: &mut PacketOutput<Socket>, args: &[String]) -> Result<bool, Error> {
    const USAGE: &str = "\
usage: ns perm [-r|--recursive] (-a|-u|-s) <owner|others>:<rights> <path>...
rights: read,write,execute (use none with -s to clear a class)
-r visits regular files under directories";

    const OPTIONS: &[Opt] = &[
        HELP_OPTION,
        RECURSIVE_OPTION,
        Opt::flag("add", Some('a'), Some("add")),
        Opt::flag("unadd", Some('u'), Some("unadd")),
        Opt::flag("set", Some('s'), Some("set")),
    ];

    let matches = Command::new("perm").options(OPTIONS).parse(args).map_err(Error::from)?;
    if matches.flag("help") {
        out.emit_text(USAGE)?;
        return Ok(true);
    }

    let op = match (matches.flag("add"), matches.flag("unadd"), matches.flag("set")) {
        (true, false, false) => PermissionOp::Add,
        (false, true, false) => PermissionOp::Unadd,
        (false, false, true) => PermissionOp::Set,
        _ => return Err(Error::invalid_argument(USAGE.into())),
    };

    let [spec, paths @ ..] = matches.positionals() else {
        return Err(Error::invalid_argument(USAGE.into()));
    };
    if paths.is_empty() {
        return Err(Error::invalid_argument(USAGE.into()));
    }

    let edit = PermissionEdit::parse(op, spec)?;
    let apply = |file: &File, metadata: &Metadata| file.set_permissions(Permissions::from_mode(edit.apply(metadata.mode())));
    FileEdit { recursive: matches.flag("recursive"), operation: "change permissions on", apply }.run(out, paths)
}
