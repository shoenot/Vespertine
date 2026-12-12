use alloc::format;
use alloc::vec::Vec;
use core::sync::atomic::{
    AtomicU32,
    AtomicUsize,
    Ordering,
};

use vespertine_abi::op::ProcOp;
use vespertine_abi::{
    AccessRights,
    CapabilityGrant,
    CapabilityID,
    HandleID,
    Invocation,
    ProcSignalSet,
    ProcTermReason,
};
use vrt::thread;
use vstd::exec::{
    Exec,
    Process,
};
use vstd::fs::{
    Path,
    resolve,
};
use vstd::{
    Error,
    NamespaceRights,
    env,
};
use vsys::{
    SysError,
    sys_close,
    sys_futex_wait,
    sys_futex_wake,
    sys_invoke,
    sys_terminate,
    sys_yield,
};

const VTEST: &str = "/Programs/vtest.app/bin/vtest";
const NOT_ELF: &str = "/Programs/vtest.app/manifest.toml";

const EXEC_CAP: CapabilityID = CapabilityID(0x6578_6563);
const NOT_ELF_CAP: CapabilityID = CapabilityID(0x6e6f_656c);
const STARTUP: &[u8] = b"vtest exec startup blob";
const STAGE2_EXIT: u32 = 42;

static SPINS: AtomicUsize = AtomicUsize::new(0);
static FUTEX: AtomicU32 = AtomicU32::new(0);
static WAKES: AtomicUsize = AtomicUsize::new(0);

fn fail(message: &str) -> Error { Error::unknown(message.into()) }

fn check(condition: bool, message: &str) -> Result<(), Error> { if condition { Ok(()) } else { Err(fail(message)) } }

// swap the body for sys_execute once it exists
fn execute(exec_handle: HandleID, args: &[&str], grants: &[CapabilityGrant], startup: &[u8]) -> Result<(), SysError> {
    let name = args[0];
    let mut args_buf = Vec::new();
    for arg in args {
        args_buf.extend_from_slice(arg.as_bytes());
        args_buf.push(0);
    }

    let op = ProcOp::Execute {
        name_ptr: name.as_ptr() as usize,
        name_len: name.len(),
        exec_handle,
        interpreter: HandleID::NONE,
        cwd_handle: env::cwd(),
        source: env::source(),
        sink: env::sink(),
        report: env::report(),
        capabilities_ptr: grants.as_ptr() as usize,
        capabilities_len: grants.len(),
        args_buffer_ptr: args_buf.as_ptr() as usize,
        args_buffer_len: args_buf.len(),
        env_buffer_ptr: 0,
        env_buffer_len: 0,
        caught: ProcSignalSet::EMPTY,
        startup_ptr: startup.as_ptr() as usize,
        startup_len: startup.len(),
    };
    sys_invoke(env::self_handle(), &Invocation::Proc(op)).map(|_| ())
}

fn granted(capability: CapabilityID) -> Result<HandleID, Error> {
    env::capability(capability).map(|grant| grant.id).ok_or_else(|| fail("missing grant"))
}

/// vtest exec: runs the child through both stages and checks it ends where stage 2 says
pub fn exec_test() -> Result<(), Error> {
    let rights = AccessRights::READ | AccessRights::EXECUTE;
    let exe = resolve(&Path::new(VTEST), rights).map_err(|error| error.context("open vtest for exec"))?;
    let not_elf = resolve(&Path::new(NOT_ELF), rights).map_err(|error| error.context("open non-ELF file"))?;

    let child = Exec::from_handle(exe, "vtest".into())
        .namespace_rights(NamespaceRights::from_access_rights(AccessRights::TRAVERSE | AccessRights::LIST))
        .descendant_rights(env::root_descendant_rights(), env::cwd_descendant_rights())
        .cwd(env::cwd(), env::cwd_rights())
        .arg("exec-stage1".into())
        .grant_new(exe, EXEC_CAP, rights)?
        .grant_new(not_elf, NOT_ELF_CAP, rights)?
        .spawn()?;
    let info = child.wait()?;

    let _ = sys_close(exe);
    let _ = sys_close(not_elf);

    if info.term_reason != ProcTermReason::Exited || info.term_code != STAGE2_EXIT {
        return Err(Error::unknown(format!(
            "exec child ended with {:?} code {} (detail {:#x}), expected Exited {}",
            info.term_reason, info.term_code, info.term_detail, STAGE2_EXIT
        )));
    }
    Ok(())
}

/// vtest exec-stage1: a failed exec leaves everything alone, then a real one replaces it all
pub fn exec_stage1() -> Result<(), Error> {
    let futex_addr = &FUTEX as *const AtomicU32 as usize;

    // neither thread ever ends: only exec's kill path gets rid of them
    let _spinner = thread::spawn(|| {
        loop {
            SPINS.fetch_add(1, Ordering::Relaxed);
        }
    })?;
    let _sleeper = thread::spawn(move || {
        loop {
            sys_futex_wait(futex_addr, 0);
            WAKES.fetch_add(1, Ordering::Release);
        }
    })?;

    // a failure inside build_image: the image is dropped, the claim is released
    let exe = granted(EXEC_CAP)?;
    let not_elf = granted(NOT_ELF_CAP)?;
    check(execute(not_elf, &["broken"], &[], &[]).is_err(), "exec of a non-ELF file succeeded")?;

    // the old image is intact
    let spins = SPINS.load(Ordering::Relaxed);
    while SPINS.load(Ordering::Relaxed) == spins {
        sys_yield();
    }
    let wakes = WAKES.load(Ordering::Acquire);
    while WAKES.load(Ordering::Acquire) == wakes {
        sys_futex_wake(futex_addr, 1);
        sys_yield();
    }
    // exec_in_progress was cleared
    thread::spawn(|| {})?.join()?;

    let grants = [CapabilityGrant::direct(exe, AccessRights::READ | AccessRights::EXECUTE, EXEC_CAP)];
    execute(exe, &["vtest-stage2", "exec-stage2"], &grants, STARTUP)?;
    Err(fail("exec returned"))
}

/// vtest exec-stage2: the new image, still the same process
pub fn exec_stage2() -> ! {
    let result = (|| -> Result<(), Error> {
        let args = env::args();
        check(args.len() == 2 && args[0] == "vtest-stage2", "argv not replaced")?;

        let pkg = unsafe { &*vrt::get_init_pkg() };
        check(pkg.startup_len == STARTUP.len() && !pkg.startup_ptr.is_null(), "startup blob missing")?;
        let startup = unsafe { core::slice::from_raw_parts(pkg.startup_ptr, pkg.startup_len) };
        check(startup == STARTUP, "startup blob corrupted")?;
        check(pkg.notifications_handle == HandleID::NONE, "notification receiver without caught signals")?;

        // only the grant this image asked for, with a fresh id
        let caps = env::capabilities();
        check(caps.len() == 1 && caps[0].capability == EXEC_CAP, "grants not replaced")?;
        check(env::capability(NOT_ELF_CAP).is_none(), "old grant leaked into new image")?;

        // fixed slots rebuilt
        check(env::self_handle() == HandleID(1) && env::memory_pool() == HandleID(4), "fixed slots moved")?;
        check(env::sink() == HandleID(3) || env::sink() == HandleID::NONE, "sink not at slot 3")?;

        // the spinner and the sleeper are gone
        let info = Process::info_from_handle(env::self_handle())?;
        check(info.active_threads == 1, "old threads survived exec")?;

        // a thread works in the new image (the stale futex queues are gone)
        thread::spawn(|| {})?.join()?;
        Ok(())
    })();

    match result {
        Ok(()) => sys_terminate(STAGE2_EXIT),
        Err(_) => sys_terminate(1),
    }
}
