use vstd::{Error, Read, Write, fs::{File, Path}};

pub fn async_write_read() -> Result<(), Error> {
    const PAYLOAD: &[u8] = b"vespertine diagnostics\n";
    let path = Path::new("/diagnostic-smoke.txt");
    let file = File::create(&path)?;
    file.write_all(PAYLOAD)?;
    file.sync()?;
    drop(file);

    let mut readback = [0; PAYLOAD.len()];
    File::open(&path)?.read_exact(&mut readback)?;
    if readback.as_slice() != PAYLOAD {
        return Err(Error::unknown("diagnostic file contents differ".into()));
    }

    Ok(())
}
