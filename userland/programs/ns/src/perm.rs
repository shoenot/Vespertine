use vcli::args::{Command, Opt};
use vstd::fs::Permissions;
use vstd::packet::PacketOutput;
use vstd::prelude::*;

use crate::common::{HELP_OPTION, RECURSIVE_OPTION};
use crate::file_tree::edit_files;

#[derive(Clone, Copy)]
enum PermissionOp {
    Add,
    Unadd,
    Set,
}

#[derive(Clone, Copy)]
enum PermissionClass {
    Owner,
    Others,
}

#[derive(Clone, Copy)]
struct PermissionEdit {
    op: PermissionOp,
    class: PermissionClass,
    rights: AccessRights,
}

impl PermissionEdit {
    fn parse(op: PermissionOp, spec: &str) -> Result<Self, Error> {
        let (class, rights) = spec.split_once(':').ok_or_else(|| {
            Error::invalid_argument("expected owner:<rights> or others:<rights>".into())
        })?;

        let class = match class {
            "owner" => PermissionClass::Owner,
            "others" => PermissionClass::Others,
            _ => return Err(Error::invalid_argument(format!("unknown permission class {class:?}"))),
        };

        let mut parsed = AccessRights::new();
        if rights != "none" || !matches!(op, PermissionOp::Set) {
            for right in rights.split(',') {
                parsed = parsed | match right {
                    "read" => AccessRights::READ,
                    "write" => AccessRights::WRITE,
                    "execute" => AccessRights::EXECUTE,
                    _ => return Err(Error::invalid_argument(format!("unknown file right {right:?}"))),
                };
            }
        }

        Ok(Self { op, class, rights: parsed })
    }

    fn apply(self, permissions: &mut Permissions) {
        let selected = match self.class {
            PermissionClass::Owner => &mut permissions.owner,
            PermissionClass::Others => &mut permissions.others,
        };

        *selected = match self.op {
            PermissionOp::Add => *selected | self.rights,
            PermissionOp::Unadd => selected.difference(self.rights),
            PermissionOp::Set => self.rights,
        };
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
    edit_files(
        out,
        paths,
        matches.flag("recursive"),
        "change permissions on",
        |file, stat| {
            let mut permissions = Permissions {
                owner: AccessRights::from_file_mode_bits((stat.mode >> 6) as u16),
                others: AccessRights::from_file_mode_bits(stat.mode as u16),
            };
            edit.apply(&mut permissions);
            file.set_permissions(permissions)
        },
    )
}
