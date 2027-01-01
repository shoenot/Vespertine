use std::fs::{
    self,
    File,
    OpenOptions,
};
use std::io::{
    self,
    Read,
    Write,
};
use std::path::{
    Path,
    PathBuf,
};
use std::thread;
use std::time::{
    Duration,
    Instant,
};

use vstd::Error;

const MIB: usize = 1024 * 1024;
const FILE_MIB: usize = 64;
const FILES: usize = 4;
const ROUNDS: usize = 5;
const SMALL_WRITES: u32 = 200;

/// closing the file drops its cached pages, so every call reads from the disk
fn read(path: &Path) -> io::Result<()> {
    let mut file = File::open(path)?;
    let mut buffer = vec![0; MIB];
    while file.read(&mut buffer)? != 0 {}
    Ok(())
}

fn write(path: &Path) -> io::Result<()> {
    let mut file = OpenOptions::new().write(true).create(true).truncate(false).open(path)?;
    let buffer = vec![0x5a; MIB];
    for _ in 0..FILE_MIB {
        file.write_all(&buffer)?;
    }
    file.sync_all()
}

fn read_together(paths: &[PathBuf]) -> io::Result<()> {
    thread::scope(|scope| {
        let readers: Vec<_> = paths.iter().map(|path| scope.spawn(move || read(path))).collect();
        readers.into_iter().try_for_each(|reader| reader.join().expect("reader panicked"))
    })
}

fn small_writes(path: &Path) -> io::Result<()> {
    let mut file = File::create(path)?;
    for _ in 0..SMALL_WRITES {
        file.write_all(&[0x5a; 4096])?;
        file.sync_all()?;
    }
    Ok(())
}

/// the median of several rounds, after one that doesn't count
fn measure(work: impl Fn() -> io::Result<()>) -> io::Result<Duration> {
    work()?;
    let mut times = Vec::with_capacity(ROUNDS);
    for _ in 0..ROUNDS {
        let started = Instant::now();
        work()?;
        times.push(started.elapsed());
    }
    times.sort();
    Ok(times[ROUNDS / 2])
}

fn row(name: &str, mib: usize, time: Duration) -> String {
    let rate = mib as f64 / time.as_secs_f64();
    let page = time.as_secs_f64() * 1e6 / (mib * 256) as f64;
    format!("{name}: {rate:.0} MiB/s, {page:.2} us per 4 KiB\n")
}

pub fn disk_bench() -> Result<String, Error> {
    let root = Path::new(".vtest-disk");
    if root.exists() {
        fs::remove_dir_all(root)?;
    }
    fs::create_dir(root)?;
    let paths: Vec<PathBuf> = (0..FILES).map(|index| root.join(index.to_string())).collect();
    for path in &paths {
        write(path)?;
    }

    let mut report = row("read, 1 file", FILE_MIB, measure(|| read(&paths[0]))?);
    report += &row("read, 4 files at once", FILE_MIB * FILES, measure(|| read_together(&paths))?);
    report += &row("write and sync", FILE_MIB, measure(|| write(&paths[0]))?);
    let small = measure(|| small_writes(&root.join("small")))?;
    report += &format!("4 KiB write and sync: {:.0} us each\n", small.as_secs_f64() * 1e6 / f64::from(SMALL_WRITES));

    fs::remove_dir_all(root)?;
    Ok(report)
}
