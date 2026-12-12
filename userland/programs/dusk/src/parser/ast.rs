use vstd::launcher::Access;
use vstd::prelude::*;

pub struct Grant {
    pub access: Access,
    pub path: String,
}

pub enum BaseNode {
    Cmd(CommandNode),
    Pipe(Box<BaseNode>, Box<BaseNode>),
}

pub enum CommandNode {
    Run { exec: String, args: Vec<String>, grants: Vec<Grant> },
    ChangeDir { path: PathBuf },
    ClearScreen,
    GetMetadata { app: String },
    Autopsy,
    NoOp,
    SetPrompt(Vec<String>),
}
