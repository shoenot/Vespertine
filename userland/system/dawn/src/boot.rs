use std::fs::File;
use std::time::{Duration, Instant};

use vasync::Handle;
use vconfig::drivers::DeviceClass;
use vespertine_abi::tag::*;
use vespertine_abi::{
    AccessRights as R,
    CapabilityID,
    Delegation,
    DirectoryOp,
    Invocation,
    MemManOp,
    PartitionGuid,
};
use vstd::Process;
use vstd::exec::{
    Namespace,
    NamespaceBinding,
    NamespaceSource,
};
use vstd::fs::{
    PathBase, link_object, open_directory_from,
};
use vstd::prelude::*;
use vstd::volume::{
    Volume,
};
use vsys::{
    sys_create_event,
    sys_duplicate,
    sys_invoke,
};

use serde::Deserialize;

use crate::construct::{
    AbsPath,
    Binding,
    BindingSource,
};
use crate::handle::Owned;
use vasync::socket::AsyncSocket;
use vasync::{AsyncRead, AsyncWrite, race};
use vstd::portal::accept_handle;

const DISK: R = R::TRAVERSE.union(R::LIST).union(R::READ).union(R::EXECUTE).union(R::WRITE).union(R::CREATE).union(R::REMOVE).union(R::MUTATE);
const DEVICES: R = R::TRAVERSE.union(R::LIST).union(R::CREATE).union(R::REMOVE);
pub const BOOT_FILES: R = R::TRAVERSE.union(R::LIST).union(R::READ).union(R::EXECUTE);
const ROOT_TIMEOUT_NS: u64 = 10_000_000_000;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BootConfig {
    root: String,
}

fn boot_files(caps: &BootCaps) -> NamespaceBinding<'static> {
    NamespaceBinding {
        delegation: Delegation::Inheritable,
        destination: "/Boot",
        source: NamespaceSource::Tree { handle: caps.boot_files, descendant_ceiling: BOOT_FILES },
        ceiling: BOOT_FILES.directory_operations(),
    }
}

/// the volume manager answers once it has attached the partition at /Volumes/Root
pub async fn wait_for_root(handle: &Handle, portal: HandleID, wanted: PartitionGuid) -> Result<Owned, Error> {
    let root = async {
        let session = handle.connect(portal, CAP_VOLUME_CONNECT, R::READ | R::WRITE).await?;
        let session = AsyncSocket::new(Socket::from(session), handle);
        session.write_all(&wanted.0).await?;
        let mut offer = [0; 8];
        session.read_exact(&mut offer).await?;
        let offer = u64::from_le_bytes(offer) as usize;
        Ok(Owned::from(accept_handle(session.socket().handle(), offer, R::READ | R::CREATE)?))
    };
    let timeout = async {
        handle.sleep(ROOT_TIMEOUT_NS).await?;
        Err(Error::not_found(format!("no disk with root GUID {wanted} appeared")))
    };
    race(root, timeout).await
}

pub fn configured_root(view: &Namespace) -> Result<PartitionGuid, Error> {
    let text = read_file(view, "/Boot/boot.toml").map_err(|error| error.context("reading boot.toml"))?;
    let config: BootConfig =
        toml::from_str(&text).map_err(|error| Error::invalid_encoding(format!("invalid boot.toml: {}", error.message())))?;
    PartitionGuid::parse_uuid(&config.root)
        .ok_or_else(|| Error::invalid_encoding(format!("boot.toml has an invalid root GUID '{}'", config.root)))
}

pub fn create_view(caps: &BootCaps) -> Result<Namespace, Error> {
    let bindings = [
        boot_files(caps),
        NamespaceBinding {
            delegation: Delegation::Inheritable,
            destination: "/Services",
            source: NamespaceSource::Tree { handle: caps.services_tree, descendant_ceiling: R::READ | R::WRITE | R::CREATE },
            ceiling: R::TRAVERSE | R::LIST,
        },
        NamespaceBinding {
            delegation: Delegation::Inheritable,
            destination: "/Devices",
            source: NamespaceSource::Tree { handle: caps.devices_tree, descendant_ceiling: DEVICES | R::READ | R::WRITE },
            ceiling: DEVICES,
        },
        NamespaceBinding {
            delegation: Delegation::Inheritable,
            destination: "/Volumes",
            source: NamespaceSource::Tree { handle: caps.volumes_tree, descendant_ceiling: DISK },
            ceiling: R::TRAVERSE | R::LIST,
        },
    ];
    Namespace::create_with_manager(caps.procman, &bindings).map_err(|error| error.context("creating Dawn's view"))
}

/// these are all the boot capabilites that dawn uses. a missing one is fatal.
#[derive(Clone, Copy)]
pub struct BootCaps {
    pub boot_files: HandleID,
    pub volumes_tree: HandleID,
    pub volume_publish: HandleID,
    pub dev_inventory: HandleID,
    pub memory: HandleID,
    pub procman: HandleID,
    pub services_tree: HandleID,
    pub devices_tree: HandleID,
    pub service_publish: HandleID,
    pub device_publish: HandleID,
    pub serial: HandleID,
    pub framebuffer: HandleID,
    pub null: HandleID,
    pub random: HandleID,
    pub log: HandleID,
    pub system: HandleID,
}

fn required(tag: CapabilityID) -> Result<HandleID, Error> {
    env::capability(tag).map(|grant| grant.id).ok_or_else(|| Error::not_found(format!("missing boot capability {tag:?}")))
}

impl BootCaps {
    pub fn take() -> Result<Self, Error> {
        Ok(Self {
            boot_files: required(CAP_BOOT_FILES)?,
            volumes_tree: required(CAP_BOOT_VOLUMES_TREE)?,
            volume_publish: required(CAP_VOLUME_PUBLISH)?,
            dev_inventory: required(CAP_BOOT_DEVICE_INVENTORY)?,
            memory: required(CAP_BOOT_MEMORY_MANAGER)?,
            procman: required(CAP_PROCMAN)?,
            services_tree: required(CAP_BOOT_SERVICES_TREE)?,
            devices_tree: required(CAP_BOOT_DEVICES_TREE)?,
            service_publish: required(CAP_SERVICE_PUBLISH)?,
            device_publish: required(CAP_DEVICE_PUBLISH)?,
            serial: required(CAP_SERIAL_WRITE)?,
            framebuffer: required(CAP_BOOT_FRAMEBUFFER)?,
            null: required(CAP_NULL)?,
            random: required(CAP_RANDOM)?,
            log: required(CAP_LOGGER)?,
            system: required(CAP_SYSINFO)?,
        })
    }
}

/// publish the kernel objects that need no provider
pub fn publish_kernel_objects(caps: &BootCaps) -> Result<(), Error> {
    let log = Owned::new(sys_duplicate(caps.log, R::WRITE, R::new())?);
    link_object(caps.service_publish, "Log", log.id()).map_err(|error| error.context("publishing /Services/Log"))?;
    link_object(caps.device_publish, "Serial", caps.serial).map_err(|error| error.context("publishing /Devices/Serial"))?;
    link_object(caps.device_publish, "Null", caps.null).map_err(|error| error.context("publishing /Devices/Null"))?;
    link_object(caps.device_publish, "Random", caps.random).map_err(|error| error.context("publishing /Devices/Random"))?;
    publish_service(caps, "System", caps.system)?;
    Ok(())
}

pub fn publish_service(caps: &BootCaps, name: &str, object: HandleID) -> Result<(), Error> {
    link_object(caps.service_publish, name, object).map_err(|error| error.context(format_args!("publishing /Services/{name}")))
}

pub struct Running {
    pub name: String,
    pub process: Process,
}

pub fn readiness() -> Result<(Owned, Owned), Error> {
    let event = Owned::new(HandleID(sys_create_event()?));
    let grant = Owned::new(sys_duplicate(event.id(), R::MUTATE, R::new())?);
    Ok((event, grant))
}

pub fn read_file(view: &Namespace, path: &str) -> Result<String, Error> {
    let file = Owned::open(view, path, R::READ)?;
    Ok(std::io::read_to_string(File::from(file))?)
}

pub fn read_root(view: &Namespace, path: &str) -> Result<String, Error> { 
    read_file(view, &format!("/Volumes/Root{path}")) 
}

pub fn export_tree(view: &Namespace, path: &str, ceiling: R) -> Result<BindingSource, Error> {
    export_path(view, &format!("/Volumes/Root{path}"), ceiling)
}

fn export_path(view: &Namespace, path: &str, ceiling: R) -> Result<BindingSource, Error> {
    let (here, below) = (ceiling.directory_operations(), ceiling);
    let dir = Owned::new(open_directory_from(path, view.handle(), HandleID::NONE, here, below)?);
    export_dir(&dir, here, below)
}

pub fn export_dir(dir: &Owned, here: R, below: R) -> Result<BindingSource, Error> {
    let op = DirectoryOp::ExportTree { rights: here, descendant_rights: below };
    let grant = Owned::new(HandleID(sys_invoke(dir.id(), &Invocation::Directory(op))?));
    Ok(BindingSource::Tree { grant, here, below })
}

/// a slot for one name beside `dir`. `rights` limits whatever ends up there
pub fn export_slot(dir: &Owned, rights: R) -> Result<BindingSource, Error> {
    let op = DirectoryOp::ExportTree { rights: R::TRAVERSE | R::CREATE, descendant_rights: rights };
    let grant = Owned::new(HandleID(sys_invoke(dir.id(), &Invocation::Directory(op))?));
    Ok(BindingSource::CreateSlot { grant, rights })
}

pub fn create_pool(memory_manager: HandleID, limit: usize) -> Result<Owned, Error> {
    let pool = sys_invoke(memory_manager, &Invocation::MemoryManager(MemManOp::CreatePool { limit }))?;
    Ok(Owned::new(HandleID(pool)))
}

fn service_rights(name: &str) -> R {
    match name {
        "Log" => R::WRITE,
        _ => R::READ,
    }
}

pub fn service_binding(view: &Namespace, name: &str) -> Result<Binding, Error> {
    let path = format!("/Services/{name}");
    let rights = service_rights(name);
    let handle = Owned::open(view, &path, rights).map_err(|error| error.context(format_args!("binding service '{name}'")))?;
    Ok(Binding {
        delegation: Delegation::Inheritable,
        at: AbsPath::new(&path)?,
        source: BindingSource::Object { handle, rights },
    })
}

pub fn device_binding(view: &Namespace, name: &str, at: &str, rights: R) -> Result<Binding, Error> {
    let path = format!("/Devices/{name}");
    let source = if rights.contains(R::TRAVERSE) {
        export_path(view, &path, rights)
    } else {
        Owned::open(view, &path, rights).map(|handle| BindingSource::Object { handle, rights })
    };
    Ok(Binding {
        delegation: Delegation::Inheritable,
        at: AbsPath::new(at)?,
        source: source.map_err(|error| error.context(format_args!("binding device '{name}'")))?,
    })
}

pub fn create_device_classes(view: &Namespace) -> Result<(), Error> {
    let base = PathBase { root: view.handle(), cwd: HandleID::NONE };
    for class in DeviceClass::ALL {
        let path = format!("/Devices/{}", class.directory());
        base.create_dir(&path).map_err(|error| Error::from(error).context(format_args!("creating {path}")))?;
    }
    Ok(())
}
