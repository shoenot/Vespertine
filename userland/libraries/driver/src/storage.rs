use vespertine_abi::tag::CAP_DISK_CONNECT;
use vespertine_abi::{
    AccessRights as R,
    HandleID,
};
use vstd::log::SystemLog;
use vstd::portal::offer_handle;
use vstd::socket::Socket;
use vstd::volume::Disk;
use vstd::{
    Read,
    StdResult,
    Write,
    provider,
    ready,
};
use vsys::sys_close;

/// announces readiness, then hands the disk to the device manager whenever it connects
pub fn serve_disk(disk: &Disk, log: &SystemLog) -> StdResult<()> {
    let accept = provider::serve(CAP_DISK_CONNECT, R::READ | R::WRITE)?;
    ready::announce()?;

    let mut message = [0; 8];
    while matches!(accept.read_exact_or_eof(&mut message), Ok(true)) {
        let [s0, s1, s2, s3, p0, p1, p2, p3] = message;
        let _ = sys_close(HandleID(u32::from_le_bytes([p0, p1, p2, p3]) as usize));
        let session = Socket::from_handle(HandleID(u32::from_le_bytes([s0, s1, s2, s3]) as usize));
        if let Err(error) = offer(&session, disk) {
            let _ = log.warn(&format!("offering the disk: {error:?}"));
        }
    }
    Ok(())
}

fn offer(session: &Socket, disk: &Disk) -> StdResult<()> {
    let id = offer_handle(session.handle(), disk.handle(), R::READ | R::CREATE)?;
    session.write_all(&(id as u64).to_le_bytes())?;
    // the offer lasts as long as the session does
    session.read_exact_or_eof(&mut [0])?;
    Ok(())
}
