#![no_std]
#![no_main]

extern crate alloc;
mod launcher;
mod meta;
mod policy;
mod boot_volume;

use vespertine_abi::tag::{
    CAP_BOOT_VOLUME, CAP_LAUNCHER_CONNECT, CAP_SERIAL_WRITE, CAP_SERVICE_PUBLISH,
};
use vespertine_abi::{
    ProcState,
    UserID,
};
use vrt::thread as rt_thread;
use vstd::auth::AuthClient;
use vstd::fs::{
    link_object,
    resolve,
};
use vstd::log::SystemLog;
use vstd::packet::{
    ReplyWriter,
    ServicePacketReader,
    decode_request,
};
use vstd::portal::PortalFactory;
use vstd::{Namespace, prelude::*};
use vstd::proc::Waiter;
use vstd::{
    Exec,
    NamespaceRights,
    Process,
};
use vsys::{
    sys_close,
    sys_yield,
};

use crate::launcher::handle_request;
use crate::policy::PolicyStore;

struct LauncherAccept {
    session: HandleID,
    caller_process: HandleID,
}

fn recv_launcher_accept(socket: &Socket) -> Result<LauncherAccept, Error> {
    let mut bytes = [0u8; 8];
    socket.read_exact(&mut bytes)?;
    Ok(LauncherAccept {
        session: HandleID(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize),
        caller_process: HandleID(u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]) as usize),
    })
}

fn spawn_launcher_session(handle: HandleID, caller_process: HandleID, policy: Arc<PolicyStore>) -> Result<(), Error> {
    rt_thread::spawn(move || {
        let log = SystemLog::connect();
        let socket = Socket::from_handle(handle);
        let caller = Process::from_handle(caller_process);
        let caller_info = match caller.info() {
            Ok(info) => info,
            Err(e) => {
                let _ = log.write_string(format!("failed to inspect launcher caller: {:?}", e));
                return;
            },
        };

        let serve = || -> Result<(), Error> {
            let mut replies = ReplyWriter::new(&socket);
            let mut packets = ServicePacketReader::service();
            while let Some(frame) = packets.read_packet(&socket)? {
                handle_request(&socket, &mut replies, decode_request(frame.as_ref())?, &log, &policy, caller_info.user)?;
            }
            Ok(())
        };
        if let Err(error) = serve() {
            let _ = log.write_string(format!("launcher session failed: {error:?}"));
        }
    })
    .map(|_| ())
    .map_err(Error::from)
}

fn launch_vlog(view: &Namespace) -> Result<Process, Error> {
    let executable = File::from_handle(vstd::fs::resolve_from(
        &Path::new("/System/Core/vlog"),
        view.handle(),
        env::cwd(),
        AccessRights::READ | AccessRights::EXECUTE,
    ).map_err(|e| e.context("opening persistent /System/Core/vlog"))?);

    let cwd = Dir::from_handle(vstd::fs::resolve_from(
        &Path::new("/"),
        view.handle(),
        env::cwd(),
        AccessRights::TRAVERSE,
    ).map_err(|e| e.context("opening vlog's private cwd"))?);

    Exec::from_handle(executable.handle(), "vlog".into())
        .private_namespace(view, cwd.handle(), AccessRights::TRAVERSE)
        .grant(CAP_SERIAL_WRITE, AccessRights::READ | AccessRights::CREATE)?
        .grant(CAP_SERVICE_PUBLISH, AccessRights::CREATE)?
        .spawn()
        .map_err(|e| e.context("spawning persistent vlog"))
}

fn connect_vlog(view: &Namespace, child: &Process) -> Result<SystemLog, Error> {
    use vespertine_abi::tag::CAP_LOGGER;
    use vstd::broker::Broker;
    use vstd::clock::get_monotonic_time;
    use vstd::fs::resolve_from;

    let start = get_monotonic_time()?;

    loop {
        match resolve_from(
            &Path::new("/System/Services/Log"),
            view.handle(),
            env::cwd(),
            AccessRights::READ,
        ) {
            Ok(handle) => {
                let portal = Broker::from_handle(handle);
                let session = portal.request(CAP_LOGGER, AccessRights::WRITE)?;
                return Ok(SystemLog::from_handle(session));
            },
            Err(e) if e.kind == ErrorKind::NotFound => {},
            Err(e) => return Err(e.context("resolving vlog's portal")),
        }

        let info = child.info()?;
        if info.state == ProcState::Terminated {
            return Err(Error::unknown(format!(
                "vlog exited before publication: {} (status {})",
                info.short_status(),
                info.status_code(),
            )));
        }

        if get_monotonic_time()?.saturating_sub(start) >= 10_000_000_000 {
            return Err(Error::unknown("timed out waiting for vlog to publish Log".into()));
        }

        sys_yield();
    }
}

fn launch_vreg(log: &SystemLog) -> Result<Process, Error> {
    log.write_string("Launching vreg".into())?;

    Exec::open(&Path::new("/System/Core/vreg"), "vreg".into())?
        .source(env::source())
        .sink(env::sink())
        .cwd(env::cwd(), AccessRights::all())
        .namespace_rights(NamespaceRights::FULL)
        .spawn()
}

fn launch_auth(log: &SystemLog) -> Result<Process, Error> {
    log.write_string("Launching auth".into())?;

    Exec::open(&Path::new("/System/Core/auth"), "auth".into())?
        .source(env::source())
        .sink(env::sink())
        .cwd(env::cwd(), AccessRights::all())
        .namespace_rights(NamespaceRights::FULL)
        .spawn()
}

fn wait_for_service(name: &str, path: &Path<'_>, process: &Process, log: Option<&SystemLog>) -> Result<(), Error> {
    println!("[INFO] Waiting for {name} service...");
    if let Some(sl) = log {
        let _ = sl.write_string(format!("waiting for {name} service"));
    }
    loop {
        match resolve(path, AccessRights::READ) {
            Ok(handle) => {
                sys_close(handle).map_err(Error::from)?;
                println!("[INFO] {name} service online");
                if let Some(sl) = log {
                    sl.write_string(format!("{name} service online"))?;
                }
                return Ok(());
            },
            Err(error) if error.kind == ErrorKind::NotFound => {
                let info = process.info().map_err(|error| error.context(format_args!("cannot check {name} service status")))?;
                if info.state == ProcState::Terminated {
                    return Err(Error::unknown(format!(
                        "{name} service {} with status {} before publishing '{}'",
                        info.short_status(),
                        info.status_code(),
                        path.as_str()
                    )));
                }
                sys_yield();
            },
            Err(error) => return Err(error.context(format_args!("waiting for {name} service"))),
        }
    }
}

fn connect_auth() -> Result<AuthClient, Error> {
    let context = |error: Error| error.context("cannot connect to Auth");
    for _ in 0..100 {
        match AuthClient::connect() {
            Ok(client) => return Ok(client),
            Err(error) if error.kind == ErrorKind::NotFound => sys_yield(),
            Err(error) => return Err(context(error)),
        }
    }

    AuthClient::connect().map_err(context)
}


#[vapp::main]
fn main(_pkg: &ProcessInitPackage) -> Result<(), Error> {
    println!("[INFO] [hesper] Entered main from initrd");

    let mounted = boot_volume::mount_system()?;
    let view = boot_volume::make_vlog_view(&mounted)?;
    drop(mounted);

    let vlog = launch_vlog(&view)?;
    let log = connect_vlog(&view, &vlog)?;

    log.info("persistent vlog received Hesper's first message")?;
    println!("[INFO] [hesper] Sent first message to vlog");

    Ok(())
}
// #[vapp::main]
// fn main(_pkg: &ProcessInitPackage) -> Result<(), Error> {
//     if let Some(volume) = env::capability(CAP_BOOT_VOLUME) {
//         boot_volume::check_workspace(volume.id)
//             .map_err(|e| e.context("checking the boot volume workspace"))?;
//         println!("[INFO] Private child read /Work/somefile from the boot volume");
//     }
//     let launcher_policy = Arc::new(PolicyStore::load()?);
//
//     let vlog = launch_vlog()?;
//     wait_for_service("vlog", &Path::new("/System/Services/Log"), &vlog, None)?;
//     let log = SystemLog::connect();
//
//     let auth = launch_auth(&log)?;
//     wait_for_service("auth", &Path::new("/System/Services/Auth"), &auth, Some(&log))?;
//     drop(auth);
//
//     let vreg = launch_vreg(&log)?;
//     wait_for_service("vreg", &Path::new("/System/Services/VRegistry"), &vreg, Some(&log))?;
//     drop(vreg);
//
//     let portal_factory = PortalFactory::request()?;
//     let (launcher_portal, launcher_accept) = portal_factory.create(CAP_LAUNCHER_CONNECT, AccessRights::READ | AccessRights::WRITE)?;
//     let services = resolve(&Path::new("/System/Services"), AccessRights::CREATE)?;
//     link_object(services, "Launcher", launcher_portal)?;
//
//     // namespace owns an arc to the portal so closing it here is safe
//     sys_close(launcher_portal).map_err(Error::from)?;
//     sys_close(services).map_err(Error::from)?;
//     drop(portal_factory);
//
//     let launcher_accept = Socket::from_handle(launcher_accept);
//
//     let mut auth = connect_auth()?;
//     let default_user = auth.default_user()?;
//     let default_uid = u16::try_from(default_user.user.id)
//         .map_err(|_| Error::invalid_encoding("default user ID exceeds u16".into()))?;
//
//     println!("[INFO] Launching gloam...");
//     log.write_string("Launching gloam".into())?;
//
//     let terminal = launcher::spawn_local(
//         "gloam",
//         &launcher_policy,
//         UserID(default_uid),
//         launcher::LaunchHandles { source: env::source(), sink: env::sink(), cwd: env::cwd() },
//     )?;
//     terminal.resume()?;
//
//     log.debug("Test message")?;
//     println!("[INFO] Hesper initialization complete. Entering event loop.");
//
//     let mut waiter = Waiter::new().readable(launcher_accept.handle());
//
//     loop {
//         waiter.wait()?;
//
//         if waiter.ready(0) {
//             match recv_launcher_accept(&launcher_accept) {
//                 Ok(accept) => {
//                     if let Err(e) = spawn_launcher_session(accept.session, accept.caller_process, launcher_policy.clone()) {
//                         let _ = log.write_string(format!("failed to spawn launcher. session: {:?}", e));
//                     }
//                 },
//                 Err(e) => {
//                     let _ = log.write_string(format!("invalid launcher accept. message: {:?}", e));
//                 },
//             }
//         }
//
//         waiter.clear();
//     }
// }
