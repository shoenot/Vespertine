use vespertine_abi::CapabilityID;
use vespertine_abi::tag::{
    CAP_BOOT_CLOCK_BROKER, CAP_BOOT_PORTAL_BROKER, CAP_BOOT_SOCKET_BROKER, CAP_BOOT_VOLUME, CAP_SERVICE_PUBLISH, CAP_BOOT_SERVICES_TREE
};
use vstd::fs::{File, link_object, resolve, resolve_from};
use vstd::prelude::*;
use vstd::volume::Volume;
use vstd::{Namespace, NamespaceBinding, NamespaceSource};

fn required_cap(tag: CapabilityID) -> Result<HandleID, Error> {
    env::capability(tag)
        .map(|grant| grant.id)
        .ok_or_else(|| Error::unknown(format!("missing startup capability {tag:?}")))
}

pub fn mount_system() -> Result<Namespace, Error> {
    let volume_cap = env::capability(CAP_BOOT_VOLUME)
        .ok_or_else(|| Error::unknown("missing boot volume".into()))?;
    let clock_cap = env::capability(CAP_BOOT_CLOCK_BROKER)
        .ok_or_else(|| Error::unknown("missing boot Clock broker".into()))?;

    let volume = Volume::borrow_handle(volume_cap.id);
    let disk_rights = AccessRights::TRAVERSE
        | AccessRights::LIST
        | AccessRights::READ
        | AccessRights::EXECUTE
        | AccessRights::WRITE
        | AccessRights::CREATE
        | AccessRights::REMOVE;    

    let disk = volume.mount(disk_rights)
        .map_err(|e| e.context("mounting the system volume"))?;
    println!("[INFO] [hesper] Mounted system volume");

    let view = Namespace::create(&[
        NamespaceBinding {
            destination: "/Volumes/System",
            source: NamespaceSource::Subtree(disk.handle()),
            ceiling: disk_rights,
        },
        NamespaceBinding {
            destination: "/System/Services/Clock",
            source: NamespaceSource::Object(clock_cap.id),
            ceiling: AccessRights::READ,
        },
    ])
    .map_err(|e| e.context("creating Hesper's first namespace"))?;
    drop(disk);

    let policy_handle = resolve_from(
        &Path::new("/Volumes/System/System/Policy/archetypes.toml"),
        view.handle(),
        env::cwd(),
        AccessRights::READ,
    )
    .map_err(|e| e.context("opening archetypes.toml on the system volume"))?;

    let policy = File::from_handle(policy_handle);
    let mut byte = [0u8; 1];
    if policy.read_at(&mut byte, 0)? != 1 {
        return Err(Error::unknown("system archetypes.toml is empty".into()));
    }
    println!("[INFO] [hesper] Read policy from system volume");

    let clock = resolve_from(
        &Path::new("/System/Services/Clock"),
        view.handle(),
        env::cwd(),
        AccessRights::READ,
    )
    .map_err(|e| e.context("resolving Clock in Hesper's namespace"))?;
    vsys::sys_close(clock).map_err(Error::from)?;
    println!("[INFO] [hesper] Resolved Clock in private namespace");

    Ok(view)
}

pub fn make_vlog_view(mounted: &Namespace) -> Result<Namespace, Error> {
    let volume = Volume::borrow_handle(required_cap(CAP_BOOT_VOLUME)?);
    let publisher = required_cap(CAP_SERVICE_PUBLISH)?;

    for (name, tag) in [
        ("Clock", CAP_BOOT_CLOCK_BROKER),
        ("Socket", CAP_BOOT_SOCKET_BROKER),
        ("Portal", CAP_BOOT_PORTAL_BROKER),
    ] {
        link_object(publisher, name, required_cap(tag)?)
            .map_err(|e| e.context(format_args!("publishing {name}")))?;
    }

    // ProcManager still originates in the bootstrap root.
    let procman = resolve(
        &Path::new("/System/Services/ProcManager"),
        AccessRights::READ,
    )?;
    let linked = link_object(publisher, "ProcManager", procman);
    let _ = vsys::sys_close(procman);
    linked?;

    let core_rights = AccessRights::TRAVERSE
        | AccessRights::LIST
        | AccessRights::READ
        | AccessRights::EXECUTE;
    let log_rights = AccessRights::TRAVERSE
        | AccessRights::LIST
        | AccessRights::READ
        | AccessRights::WRITE
        | AccessRights::CREATE
        | AccessRights::REMOVE;
    let service_rights = AccessRights::TRAVERSE
        | AccessRights::LIST
        | AccessRights::READ;

    let core = volume.export_subtree(
        mounted,
        &Path::new("/Volumes/System/System/Core"),
        core_rights,
    )?;
    let logs = volume.export_subtree(
        mounted,
        &Path::new("/Volumes/System/System/Logs"),
        log_rights,
    )?;

    Namespace::create(&[
        NamespaceBinding {
            destination: "/System/Core",
            source: NamespaceSource::Subtree(core.handle()),
            ceiling: core_rights,
        },
        NamespaceBinding {
            destination: "/System/Logs",
            source: NamespaceSource::Subtree(logs.handle()),
            ceiling: log_rights,
        },
        NamespaceBinding {
            destination: "/System/Services",
            source: NamespaceSource::Subtree(required_cap(CAP_BOOT_SERVICES_TREE)?),
            ceiling: service_rights,
        },
    ])
}
