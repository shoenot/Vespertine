use vcli::args::{
    Command,
    Opt,
};
use vstd::packet::PacketByteReader;
use vstd::prelude::*;

use crate::write_help;

static WRITE_OPTIONS: &[Opt] = &[Opt::flag("help", Some('h'), Some("help")), Opt::value("output-file", Some('o'), Some("output-file"))];

pub fn run(args: &[String]) -> Result<(), Error> {
    let matches = Command::new("write").options(WRITE_OPTIONS).parse(args).map_err(Error::from)?;

    if matches.flag("help") {
        write_help("usage: stream write -o <file> [text...]")?;
    }

    let Some(path_str) = matches.value("output-file") else {
        return Err(Error::invalid_argument("stream write needs a file to write to".into()));
    };

    let pathbuf = PathBuf::from_str(path_str);
    let path = pathbuf.as_path();

    let outfile = match File::open_with_rights(&path, AccessRights::WRITE) {
        Ok(file) => file,
        Err(e) if e.kind == ErrorKind::NotFound => File::create(&path)?,
        Err(e) => return Err(e),
    };

    let write_output =
        |bytes: &[u8]| outfile.write_all(bytes).map_err(|error| error.context(format_args!("cannot write '{}'", path.as_str())));

    if matches.positional_count() != 0 {
        let mut s = String::new();
        for (i, word) in matches.positionals().iter().enumerate() {
            if i > 0 {
                s.push_str(" ");
            }

            s.push_str(word);
        }
        write_output(s.as_bytes())?;
    } else {
        let reader = PacketByteReader::stdin();
        let mut buf = [0u8; 4096];
        loop {
            let n = reader.read(&mut buf).map_err(|e| e.context("cannot read input from source"))?;
            if n == 0 {
                break;
            }
            write_output(&buf[..n])?
        }
    };
    Ok(())
}
