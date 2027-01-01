use std::sync::{
    Arc,
    OnceLock,
};
use std::thread;

use vespertine_abi::AccessRights as R;
use vespertine_abi::tag::CAP_DRIVER_SOURCE;
use vstd::exec::Namespace;
use vstd::fs::open_directory_from;
use vstd::log::SystemLog;
use vstd::portal::{
    create_portal,
    offer_handle_with_descendants,
};
use vstd::prelude::*;
use vsys::sys_duplicate;

use crate::boot::RootDisk;
use crate::handle::Owned;

const STACK: usize = 64 * 1024;

/// hands out the boot drivers at once, and the installed ones when root is mounted
pub fn source(boot_view: Arc<Namespace>, root: Arc<OnceLock<RootDisk>>, log: Arc<SystemLog>) -> Result<Owned, Error> {
    let (portal, accept) = create_portal(CAP_DRIVER_SOURCE, R::READ | R::WRITE)?;
    let handle = Owned::new(sys_duplicate(portal.handle(), R::READ, R::new())?);
    thread::Builder::new().stack_size(STACK).spawn(move || {
        let mut bytes = [0; 8];
        while matches!(accept.read_exact_or_eof(&mut bytes), Ok(true)) {
            let [s0, s1, s2, s3, p0, p1, p2, p3] = bytes;
            drop(Owned::new(HandleID(u32::from_le_bytes([p0, p1, p2, p3]) as usize)));
            let session = Socket::from_handle(HandleID(u32::from_le_bytes([s0, s1, s2, s3]) as usize));

            let served = offer(&session, &boot_view, "/Boot/System/Drivers")
                .and_then(|()| offer(&session, &root.wait().view, "/Volumes/Root/System/Drivers"));
            if let Err(error) = served {
                let _ = log.write_string(format!("dawn: offering drivers: {error:?}"));
            }
            // the offers last as long as the session does
            let _ = session.read_exact_or_eof(&mut [0]);
        }
    })?;
    Ok(handle)
}

fn offer(session: &Socket, view: &Namespace, path: &str) -> Result<(), Error> {
    let here = R::TRAVERSE | R::LIST;
    let below = here | R::READ;
    let directory = Owned::new(open_directory_from(path, view.handle(), HandleID::NONE, here, below)?);
    let id = offer_handle_with_descendants(session.handle(), directory.id(), here, below)?;
    session.write_all(&(id as u64).to_le_bytes())?;
    Ok(())
}
