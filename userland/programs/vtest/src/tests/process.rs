use std::fs::{
    self,
    File,
};
use std::io::{
    Read,
    Write,
};
use std::os::vespertine::fs::symlink;
use std::path::Path;
use std::process::{
    Command,
    Stdio,
};

use vespertine_abi::TaskGroupInfo;
use vespertine_abi::tag::{
    CAP_LAUNCHER_CONNECT,
    CAP_SPAWNER_CONNECT,
};
use vstd::{
    Error,
    env,
};
use vsys::sys_describe;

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

/// copies its input to its output
pub fn process_cat() -> Result<(), Error> {
    std::io::copy(&mut std::io::stdin(), &mut std::io::stdout())?;
    Ok(())
}

/// prints the working directory and the executable's path
pub fn process_where() -> Result<(), Error> {
    println!("{}\n{}", std::env::current_dir()?.display(), std::env::current_exe()?.display());
    Ok(())
}

fn group_members() -> Result<usize, Error> { Ok(sys_describe::<TaskGroupInfo>(env::task_group())?.members) }

/// a child joins our task group, and can be killed
fn group_and_kill() -> Result<(), Error> {
    let before = group_members()?;
    let mut child = Command::new("vtest").arg("process-cat").stdin(Stdio::piped()).spawn()?;
    let members = group_members()?;
    child.kill()?;
    let status = child.wait()?;
    assert_eq!(members, before + 1);
    assert_eq!(status.code(), None);
    child.kill()?;
    Ok(())
}

/// a loose executable, started through a link and in another directory
fn paths(root: &Path) -> Result<(), Error> {
    let (program, link) = (root.join("program"), root.join("link"));
    fs::copy(std::env::current_exe()?, &program)?;
    symlink("program", &link)?;

    let output = Command::new(&link).arg("process-where").current_dir(root).output()?;
    let expected = format!("{}\n{}\n", fs::canonicalize(root)?.display(), fs::canonicalize(&program)?.display());
    assert!(output.status.success(), "{}: {}", output.status, String::from_utf8_lossy(&output.stderr));
    assert_eq!(String::from_utf8_lossy(&output.stdout), expected);
    Ok(())
}

fn redirection(root: &Path) -> Result<(), Error> {
    let (input, output) = (root.join("input"), root.join("output"));
    let bytes: Vec<u8> = (0..SIZE).map(|i| i as u8).collect();
    fs::write(&input, &bytes)?;

    let status = Command::new("vtest").arg("process-cat").stdin(File::open(&input)?).stdout(File::create(&output)?).status()?;
    assert!(status.success(), "{status}");
    assert!(fs::read(&output)? == bytes);
    Ok(())
}

pub fn process_test() -> Result<(), Error> {
    if env::capability(CAP_LAUNCHER_CONNECT).is_none() {
        return Err(Error::unknown("missing local launcher".into()));
    }
    group_and_kill()?;

    let root = Path::new(".vtest-process");
    if root.exists() {
        fs::remove_dir_all(root)?;
    }
    fs::create_dir(root)?;
    paths(root)?;
    redirection(root)?;
    fs::remove_dir_all(root)?;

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
