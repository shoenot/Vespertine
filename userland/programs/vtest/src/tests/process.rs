use std::io::{
    Read,
    Write,
};
use std::process::{
    Command,
    Stdio,
};

use vespertine_abi::tag::{
    CAP_LAUNCHER_CONNECT,
    CAP_SPAWNER_CONNECT,
};
use vstd::{
    Error,
    env,
};

const SIZE: usize = 128 * 1024;

pub fn process_child() -> Result<(), Error> {
    if env::capability(CAP_LAUNCHER_CONNECT).is_some() || env::capability(CAP_SPAWNER_CONNECT).is_none() {
        return Err(Error::unknown("wrong inherited capabilities".into()));
    }
    let mut input = Vec::new();
    std::io::stdin().read_to_end(&mut input)?;
    if input == b"nested" {
        let status =
            Command::new("vtest").arg("process-child").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status()?;
        std::process::exit(status.code().unwrap_or(1));
    }
    std::io::stderr().write_all(&vec![b'e'; SIZE])?;
    std::io::stdout().write_all(&vec![b'o'; SIZE])?;
    std::process::exit(37)
}

pub fn process_test() -> Result<(), Error> {
    if env::capability(CAP_LAUNCHER_CONNECT).is_none() {
        return Err(Error::unknown("missing local launcher".into()));
    }
    let output = Command::new("vtest").arg("process-child").output()?;
    if output.status.code() != Some(37) || output.stdout != vec![b'o'; SIZE] || output.stderr != vec![b'e'; SIZE] {
        return Err(Error::unknown(format!("unexpected output: {} ({}, {})", output.status, output.stdout.len(), output.stderr.len())));
    }
    let mut child = Command::new("vtest").arg("process-child").stdin(Stdio::piped()).spawn()?;
    if child.id() == std::process::id() || child.try_wait()?.is_some() {
        return Err(Error::unknown("expected a waiting child".into()));
    }
    child.stdin.take().unwrap().write_all(b"nested")?;
    let status = child.wait()?;
    if status.code() != Some(37) || child.try_wait()? != Some(status) {
        return Err(Error::unknown(format!("unexpected nested child status: {status}")));
    }
    Ok(())
}
