use std::sync::atomic::{
    AtomicU32,
    AtomicUsize,
    Ordering,
};

use std::thread;
use vstd::Error;
use vsys::{
    SysError,
    sys_futex_wait,
    sys_futex_wake,
    sys_yield,
};

static RELEASE: AtomicU32 = AtomicU32::new(0);
static FINISHED: AtomicUsize = AtomicUsize::new(0);

fn touch_stack() {
    let mut page = [0u8; 4096];
    core::hint::black_box(&mut page);
}

fn spawn_with_stack(size: usize, f: impl FnOnce() + Send + 'static) -> Result<thread::JoinHandle<()>, Error> {
    thread::Builder::new().stack_size(size).spawn(f).map_err(Error::from)
}

fn join_batch() -> Result<(), Error> {
    let mut batch = Vec::with_capacity(8);
    for _ in 0..8 {
        batch.push(spawn_with_stack(64 * 1024, touch_stack)?);
    }
    for worker in batch {
        worker.join().unwrap();
    }
    Ok(())
}

fn detach_batch() -> Result<(), Error> {
    let target = FINISHED.load(Ordering::Acquire) + 8;
    for _ in 0..8 {
        drop(spawn_with_stack(64 * 1024, || {
            touch_stack();
            FINISHED.fetch_add(1, Ordering::Release);
        })?);
    }
    while FINISHED.load(Ordering::Acquire) != target {
        sys_yield();
    }
    Ok(())
}

pub fn thread_tests() -> Result<(), Error> {
    let word = AtomicU32::new(0);
    let addr = word.as_ptr() as usize;
    sys_futex_wait(addr, 1, 0)?;

    let deadline = vsys::sys_get_monotonic_time()? as u64 + 5_000_000;
    assert_eq!(sys_futex_wait(addr, 0, deadline), Err(SysError::TimedOut));
    assert!(vsys::sys_get_monotonic_time()? as u64 >= deadline);
    assert_eq!(sys_futex_wake(addr, 1)?, 0);

    run(|_| Ok(()))
}

pub fn threads_probe() -> Result<(), Error> {
    use vstd::{
        HandleReader,
        HandleWriter,
    };
    use vstd::{
        Read,
        Write,
        env,
    };

    let sink = HandleWriter::new(env::sink());
    let source = HandleReader::new(env::source());
    run(|phase| {
        sink.write_all(&[phase])?;
        let mut ack = [0];
        source.read_exact(&mut ack)?;
        assert_eq!(ack, [phase]);
        Ok(())
    })
}

fn run(mut checkpoint: impl FnMut(u8) -> Result<(), Error>) -> Result<(), Error> {
    join_batch()?;
    detach_batch()?;
    checkpoint(b'B')?;
    let release_addr = &RELEASE as *const AtomicU32 as usize;

    assert!(spawn_with_stack(usize::MAX, || {}).is_err());

    let hold = move || {
        touch_stack();
        while RELEASE.load(Ordering::Acquire) == 0 {
            sys_futex_wait(release_addr, 0, vsys::NO_DEADLINE).expect("futex wait failed");
        }
    };
    let first = spawn_with_stack(64 * 1024 + 1, hold)?;
    let second = spawn_with_stack(512 * 1024, hold)?;
    checkpoint(b'S')?;
    RELEASE.store(1, Ordering::Release);
    sys_futex_wake(release_addr, 2).expect("futex wake failed");
    first.join().unwrap();
    second.join().unwrap();

    for _ in 0..32 {
        join_batch()?;
    }
    checkpoint(b'J')?;
    for _ in 0..32 {
        detach_batch()?;
        checkpoint(b'D')?;
    }
    Ok(())
}
