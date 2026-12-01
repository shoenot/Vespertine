use alloc::format;

use vstd::clock::Time;
use vstd::fs::{
    Dir,
    File,
    Path,
};
use vstd::{
    Error,
    Read,
    Write,
};

pub fn async_write_read() -> Result<(), Error> {
    let (seconds, nanos) = Time::now();
    let filename = format!(".vtest-{seconds}-{nanos}");
    let path = Path::new(&filename);

    // File creation is exclusive, so this test can remove the path it created.
    let file = File::create(&path)?;
    let result = check_file(file, &path);
    result.and(Dir::remove(&path))
}

fn check_file(file: File, path: &Path<'_>) -> Result<(), Error> {
    const PAYLOAD: &[u8] = b"vespertine diagnostics\n";
    file.write_all(PAYLOAD)?;
    file.sync()?;
    drop(file);

    let mut readback = [0; PAYLOAD.len()];
    File::open(path)?.read_exact(&mut readback)?;
    if readback.as_slice() != PAYLOAD {
        return Err(Error::unknown("diagnostic file contents differ".into()));
    }
    Ok(())
}
