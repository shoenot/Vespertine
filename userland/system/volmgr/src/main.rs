mod gpt;

use std::collections::BTreeMap;

use vespertine_abi::tag::{
    CAP_VOLUME_CONNECT,
    CAP_VOLUME_PUBLISH,
};
use vespertine_abi::{
    AccessRights as R,
    PartitionGuid,
    Signal,
};
use vstd::fs::{
    link_object,
    open_beneath,
    open_directory_from,
    read_dir,
    unlink_object,
    watch,
};
use vstd::log::SystemLog;
use vstd::portal::offer_handle;
use vstd::prelude::*;
use vstd::volume::{
    Disk,
    PartitionInfo,
    Volume,
};
use vstd::{
    Handle,
    StdResult,
    provider,
    ready,
};
use vsys::{
    sys_close,
    sys_wait,
};

const STORAGE: &str = "/Devices/Storage";

struct Partition {
    name: String,
    guid: PartitionGuid,
    volume: Handle,
}

struct Manager {
    log: SystemLog,
    storage: Handle,
    /// every name that has been looked at, with the partitions published for it
    seen: BTreeMap<String, Vec<Partition>>,
}

fn label(partition: &PartitionInfo) -> String {
    let len = partition.label.iter().position(|&unit| unit == 0).unwrap_or(partition.label.len());
    String::from_utf16_lossy(&partition.label[..len])
}

impl Manager {
    fn report(&self, what: &str, error: &Error) { let _ = self.log.error(&format!("{what}: {error:?}")); }

    fn publish(&self, name: &str, disk: &Disk, partition: &PartitionInfo) -> StdResult<Handle> {
        let volume = disk.create_volume(partition)?;
        link_object(self.storage.id(), name, volume.id())?;
        let mib = partition.total_sectors / 2048;
        let _ = self.log.info(&format!("{name}: {mib} MiB, guid {}, label '{}'", partition.unique_guid, label(partition)));
        Ok(volume)
    }

    /// returns the partitions it published, none if name isn't a disk
    fn add(&self, name: &str) -> StdResult<Vec<Partition>> {
        let disk = Disk::from_handle(open_beneath(self.storage.id(), name, R::READ | R::CREATE, R::new())?);
        let Ok(info) = disk.info() else { return Ok(Vec::new()) };

        let mut published = Vec::new();
        for partition in gpt::read_partitions(&disk, &info)? {
            let name = format!("{name}p{}", partition.index + 1);
            match self.publish(&name, &disk, &partition) {
                Ok(volume) => published.push(Partition { name, guid: partition.unique_guid, volume }),
                Err(error) => self.report(&name, &error),
            }
        }
        Ok(published)
    }

    fn update(&mut self, names: &[String]) {
        let gone: Vec<String> = self.seen.keys().filter(|name| !names.contains(name)).cloned().collect();
        for name in gone {
            for partition in self.seen.remove(&name).unwrap_or_default() {
                if let Err(error) = unlink_object(self.storage.id(), &partition.name) {
                    self.report(&partition.name, &error);
                }
            }
        }

        for name in names {
            if self.seen.contains_key(name) || self.seen.values().flatten().any(|partition| partition.name == *name) {
                continue;
            }
            let published = self.add(name).unwrap_or_else(|error| {
                self.report(name, &error);
                Vec::new()
            });
            self.seen.insert(name.clone(), published);
        }
    }

    fn find(&self, guid: PartitionGuid) -> StdResult<Option<&Partition>> {
        let mut matches = self.seen.values().flatten().filter(|partition| partition.guid == guid);
        let first = matches.next();
        if matches.next().is_some() {
            return Err(Error::io(format!("more than one partition has the root GUID {guid}")));
        }
        Ok(first)
    }
}

/// Dawn's connection, and the GUID it wants as root
fn root_request(accept: &Socket) -> StdResult<(Socket, PartitionGuid)> {
    let mut message = [0; 8];
    accept.read_exact(&mut message)?;
    let [s0, s1, s2, s3, p0, p1, p2, p3] = message;
    let _ = sys_close(HandleID(u32::from_le_bytes([p0, p1, p2, p3]) as usize));
    let session = Socket::from_handle(HandleID(u32::from_le_bytes([s0, s1, s2, s3]) as usize));
    let mut guid = [0; 16];
    session.read_exact(&mut guid)?;
    Ok((session, PartitionGuid(guid)))
}

fn hand_over(session: &Socket, volume: &Handle) -> StdResult<()> {
    let id = offer_handle(session.handle(), volume.id(), R::READ | R::CREATE)?;
    session.write_all(&(id as u64).to_le_bytes())?;
    // the offer lasts as long as the session does
    session.read_exact_or_eof(&mut [0])?;
    Ok(())
}

fn run(log: SystemLog) -> StdResult<()> {
    let volumes = env::capability(CAP_VOLUME_PUBLISH).ok_or_else(|| Error::access_denied("no volume publisher".into()))?.id;
    let accept = provider::serve(CAP_VOLUME_CONNECT, R::READ | R::WRITE)?;
    let rights = R::TRAVERSE | R::LIST | R::CREATE | R::REMOVE;
    let storage = Handle::from_id(open_directory_from(STORAGE, env::root(), env::cwd(), rights, R::READ | R::CREATE)?);
    let changes = watch(storage.id())?;
    let mut manager = Manager { log, storage, seen: BTreeMap::new() };
    ready::announce()?;

    let (session, wanted) = root_request(&accept)?;
    let mut waiting = Some(session);
    loop {
        // listing the watch also marks what it returns as seen
        let names = read_dir(changes.id())?.map(|entry| Ok(entry?.name)).collect::<StdResult<Vec<_>>>()?;
        manager.update(&names);

        if let Some(session) = &waiting &&
            let Some(root) = manager.find(wanted)?
        {
            Volume::borrow_handle(root.volume.id()).attach(volumes, "Root").map_err(|error| error.context("attaching root"))?;
            let _ = manager.log.info(&format!("attached {} at /Volumes/Root", root.name));
            hand_over(session, &root.volume)?;
            waiting = None;
        }
        sys_wait(changes.id(), Signal::READABLE)?;
    }
}

fn main() {
    if let Err(error) = run(SystemLog::connect()) {
        let _ = SystemLog::connect().error(&error.to_string());
        eprintln!("volmgr: {error}");
        std::process::exit(1);
    }
}
