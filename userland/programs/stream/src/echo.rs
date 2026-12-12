use vcli::args::{
    Command,
    Opt,
};
use vstd::packet::PacketOutput;
use vstd::prelude::*;

use crate::write_help;

static ECHO_OPTIONS: &[Opt] = &[Opt::flag("help", Some('h'), Some("help"))];

pub fn run(args: &[String]) -> Result<(), Error> {
    let matches = Command::new("echo").options(ECHO_OPTIONS).parse(args).map_err(Error::from)?;

    if matches.flag("help") {
        return write_help("usage: stream echo [text...]");
    }

    let mut s = String::new();
    for (i, word) in matches.positionals().iter().enumerate() {
        if i > 0 {
            s.push_str(" ");
        }

        s.push_str(word);
    }

    PacketOutput::stdout().emit_text(&s)
}
