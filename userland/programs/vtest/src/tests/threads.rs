use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use vstd::Error;
use vrt::syscall::{SysError, sys_futex_wait, sys_futex_wake, sys_yield};
use vrt::thread;

static RELEASE: AtomicU32 = AtomicU32::new(0);
static FINISHED: AtomicUsize = AtomicUsize::new(0);

fn touch_stack() {
    let mut page = [0u8; 4096];
    core::hint::black_box(&mut page);
}

fn join_batch() -> Result<(), Error> {
    let mut batch = Vec::with_capacity(8);
    for _ in 0..8 {
        batch.push(thread::spawn(touch_stack)?);
    }
    for worker in batch {
        assert_eq!(worker.join()?, 0);
    }
    Ok(())
}

fn detach_batch() -> Result<(), Error> {
    let target = FINISHED.load(Ordering::Acquire) + 8;
    for i in 0..8 {
        let worker = thread::spawn_with_stack(64 * 1024, || {
            touch_stack();
            FINISHED.fetch_add(1, Ordering::Release);
        })?;
        if i % 2 == 0 {
            worker.detach();
        } else {
            drop(worker);
        }
    }
    while FINISHED.load(Ordering::Acquire) != target {
        sys_yield();
    }
    Ok(())
}

pub fn thread_tests() -> Result<(), Error> {
    run(|_| Ok(()))
}

#[cfg(feature = "host-diagnostics")]
pub fn threads_probe() -> Result<(), Error> {
    use vstd::{Read, Write, env, socket::Socket};

    let sink = Socket::borrow_handle(env::sink());
    let source = Socket::borrow_handle(env::source());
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

    for size in [0, 16 * 1024 - 1, usize::MAX] {
        assert!(matches!(
            thread::spawn_with_stack(size, || {}),
            Err(SysError::InvalidArgument)
        ));
    }

    let hold = move || {
        touch_stack();
        while RELEASE.load(Ordering::Acquire) == 0 {
            sys_futex_wait(release_addr, 0);
        }
    };
    let first = thread::spawn_with_stack(64 * 1024 + 1, hold)?;
    let second = thread::spawn_with_stack(512 * 1024, hold)?;
    checkpoint(b'S')?;
    RELEASE.store(1, Ordering::Release);
    sys_futex_wake(release_addr, 2);
    assert_eq!(first.join()?, 0);
    assert_eq!(second.join()?, 0);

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
