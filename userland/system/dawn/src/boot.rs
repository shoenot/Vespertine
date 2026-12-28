use vespertine_abi::tag::*;
use vespertine_abi::{
    AccessRights as R,
    CapabilityID,
    Delegation,
    DirectoryOp,
    Invocation,
    MemManOp,
    PartitionGuid,
    Signal,
};
use vstd::Process;
use vstd::exec::{
    Namespace,
    NamespaceBinding,
    NamespaceSource,
};
use vstd::fs::{
    link_object,
    open_directory_from,
};
use vstd::log::SystemLog;
use vstd::portal::{
    self,
    create_service_portal,
};
use vstd::prelude::*;
use vstd::proc::Waiter;
use vstd::time::get_monotonic_time;
use vstd::volume::{
    Volume,
    VolumeInfo,
    VolumeInventory,
};
use vsys::{
    sys_create_event,
    sys_duplicate,
    sys_invoke,
};

use crate::construct::{
    AbsPath,
    Binding,
    BindingSource,
    ChildSpec,
    Image,
    Slot,
    Stdio,
    View,
    construct,
};
use crate::handle::Owned;
use crate::issue;

const DISK: R = R::TRAVERSE.union(R::LIST).union(R::READ).union(R::EXECUTE).union(R::WRITE).union(R::CREATE).union(R::REMOVE).union(R::MUTATE);
const READ_TREE: R = R::READ.union(R::TRAVERSE).union(R::LIST);
const WRITE_TREE: R = READ_TREE.union(R::WRITE).union(R::CREATE).union(R::REMOVE);
pub const READY_TIMEOUT_NS: usize = 10_000_000_000;
const MIB: usize = 1024 * 1024;

pub struct Attached {
    pub info: VolumeInfo,
    pub handle: Owned,
}

pub struct BootVolumes {
    entries: Vec<Attached>,
    root_index: usize,
}

impl BootVolumes {
    pub fn discover(inventory: VolumeInventory) -> Result<Self, Error> {
        let record = env::startup_bytes();
        if record.len() != 20 || &record[..4] != b"VBR1" {
            return Err(Error::io("missing or invalid volume boot record".into()));
        }
        let wanted = PartitionGuid(record[4..].try_into().unwrap());

        let count = inventory.count()?;
        let mut entries = Vec::with_capacity(count);
        let mut root_index = None;

        for index in 0..count {
            let info = inventory.describe(index)?;
            println!(
                "[INFO] [dawn] volume {} guid={} start={} sectors={}",
                info.attachment, info.unique_guid, info.start_sector, info.total_sectors,
            );

            if info.unique_guid == wanted {
                if root_index.is_some() {
                    return Err(Error::io(format!("duplicate root GUID {wanted}")));
                }
                root_index = Some(index);
            }

            let handle = Owned::new(inventory.acquire(info.attachment)?);
            entries.push(Attached { info, handle });
        }

        let root_index = root_index.ok_or_else(|| Error::io(format!("configured root GUID {wanted} is absent")))?;

        Ok(Self { entries, root_index })
    }

    pub fn root(&self) -> &Attached { &self.entries[self.root_index] }
}

/// these are all the boot capabilites that dawn uses. a missing one is fatal.
#[derive(Clone, Copy)]
pub struct BootCaps {
    pub vol_inventory: HandleID,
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
}

fn required(tag: CapabilityID) -> Result<HandleID, Error> {
    env::capability(tag).map(|grant| grant.id).ok_or_else(|| Error::not_found(format!("missing boot capability {tag:?}")))
}

impl BootCaps {
    pub fn take() -> Result<Self, Error> {
        Ok(Self {
            vol_inventory: required(CAP_BOOT_VOLUME_INVENTORY)?,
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
        })
    }
}

/// dawn's own view: the persistent volume plus the live publication trees
/// dawn resolves through this handle explicitly: its startup root is the empty bootstrap view
pub fn management_view(caps: &BootCaps, root: HandleID) -> Result<Namespace, Error> {
    let disk = Volume::borrow_handle(root).mount(DISK).map_err(|error| error.context("mounting the system volume"))?;
    Namespace::create_with_manager(
        caps.procman,
        &[
            NamespaceBinding {
                delegation: Delegation::Inheritable,
                destination: "/Volumes/Root",
                source: NamespaceSource::Tree { handle: disk.handle(), descendant_ceiling: DISK },
                ceiling: DISK.directory_operations(),
            },
            NamespaceBinding {
                delegation: Delegation::Inheritable,
                destination: "/Services",
                source: NamespaceSource::Tree { handle: caps.services_tree, descendant_ceiling: R::READ | R::WRITE | R::CREATE },
                ceiling: R::TRAVERSE | R::LIST,
            },
            NamespaceBinding {
                delegation: Delegation::Inheritable,
                destination: "/Devices",
                source: NamespaceSource::Tree { handle: caps.devices_tree, descendant_ceiling: R::READ | R::WRITE },
                ceiling: R::TRAVERSE | R::LIST,
            },
        ],
    )
    .map_err(|error| error.context("creating Dawn's management view"))
}

/// publish the kernel objects that need no provider
pub fn publish_kernel_objects(caps: &BootCaps, sysinfo: HandleID) -> Result<(), Error> {
    link_object(caps.service_publish, "System", sysinfo).map_err(|error| error.context("publishing /Services/System"))?;
    link_object(caps.device_publish, "Serial", caps.serial).map_err(|error| error.context("publishing /Devices/Serial"))?;
    link_object(caps.device_publish, "Null", caps.null).map_err(|error| error.context("publishing /Devices/Null"))?;
    link_object(caps.device_publish, "Random", caps.random).map_err(|error| error.context("publishing /Devices/Random"))?;
    Ok(())
}

/// a boot provider: a system service started in order, with a fixed view
/// trees are volume paths bound at the same path, objects are management-view paths bound at the same path
pub struct Provider {
    pub name: &'static str,
    pub publishes: &'static str,
    pub memory: usize,
    pub trees: &'static [(&'static str, R)],
    pub services: &'static [&'static str],
    pub devices: &'static [(&'static str, R)],
}

pub const PROVIDERS: &[Provider] = &[
    Provider { 
        name: "vlog",
        publishes: "Log",
        memory: 16 * MIB, 
        trees: &[("/System/Logs", WRITE_TREE)], 
        services: &[], 
        devices: &[("Serial", R::WRITE)] },
    Provider { 
        name: "auth",
        publishes: "Auth",
		memory: 16 * MIB,
		trees: &[("/System/Accounts",
		READ_TREE)],
		services: &["Log"],
		devices: &[] ,
    },
    Provider {
        name: "vreg",
        publishes: "VRegistry",
        memory: 16 * MIB,
        trees: &[("/System/Registry", READ_TREE), ("/Programs", READ_TREE)],
        services: &["Log"],
        devices: &[],
    },
];

pub const NETWORK: Provider = Provider { 
    name: "vnet",
    publishes: "Network",
	memory: 64 * MIB,
	trees: &[],
	services: &["Log"],
	devices: &[("Link0",
	R::READ)] 
};

pub struct Service {
    pub provider: &'static Provider,
    pub portal: Owned,
}

impl Service {
    pub fn publish(caps: &BootCaps, provider: &'static Provider) -> Result<Self, Error> {
        let context = |error: Error| error.context(format_args!("publishing /Services/{}", provider.publishes));
        let portal = Owned::from(create_service_portal().map_err(|error| context(error.into()))?);
        let connect_only = Owned::new(sys_duplicate(portal.id(), R::READ, R::new())?);
        link_object(caps.service_publish, provider.publishes, connect_only.id()).map_err(context)?;
        Ok(Self { provider, portal })
    }

    pub fn set_activatable(&self, activatable: bool) -> Result<(), Error> { Ok(portal::set_activatable(self.portal.id(), activatable)?) }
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

pub fn begin(caps: &BootCaps, view: &Namespace, service: &Service) -> Result<(Process, Owned), Error> {
    let context = |error: Error| error.context(format_args!("starting provider '{}'", service.provider.name));
    let (event, ready) = readiness().map_err(context)?;
    let spec = provider_spec(caps, view, service, ready).map_err(context)?;
    let process = construct(caps.procman, spec).map_err(context)?;
    Ok((process, event))
}

fn provider_spec(caps: &BootCaps, view: &Namespace, service: &Service, ready: Owned) -> Result<ChildSpec, Error> {
    let provider = service.provider;
    let mut bindings = Vec::with_capacity(provider.trees.len() + provider.services.len() + provider.devices.len());
    for &(path, ceiling) in provider.trees {
        bindings.push(Binding { delegation: Delegation::Inheritable, at: AbsPath::new(path)?, source: export_tree(view, path, ceiling)? });
    }
    for &name in provider.services {
        bindings.push(service_binding(view, name)?);
    }
    for &(name, rights) in provider.devices {
        bindings.push(device_binding(view, name, &format!("/Devices/{name}"), rights)?);
    }

    let executable = format!("/Volumes/Root/System/Core/{}", provider.name);
    let executable = Owned::open(view, &executable, R::READ | R::EXECUTE)?;

    let serve = Owned::new(sys_duplicate(service.portal.id(), R::MUTATE, R::new())?);

    Ok(ChildSpec {
        name: provider.name.into(),
        exec_path: None,
        image: Image::Static(executable),
        identity: issue::system(),
        pool: create_pool(caps.memory, provider.memory)?,
        view: View::Build { bindings, cwd: AbsPath::new("/")?, cwd_below: R::new() },
        slots: vec![
            Slot {
                delegation: Delegation::Local,
                tag: CAP_SERVICE_SERVE,
                handle: serve,
                rights: R::MUTATE,
                descendant_rights: R::new(),
            },
            Slot { delegation: Delegation::Inheritable, tag: CAP_READY, handle: ready, rights: R::MUTATE, descendant_rights: R::new() },
        ],
        stdio: Stdio { source: None, sink: Owned::duplicate(env::sink(), R::WRITE)?, report: Owned::duplicate(env::report(), R::WRITE)? },
        invocation_name: provider.name.into(),
        args: Vec::new(),
        image_env: Vec::new(),
        startup: Vec::new(),
        caught: vespertine_abi::ProcSignalSet::EMPTY,
        suspended: false,
        task_group: None,
    })
}

pub fn export_tree(view: &Namespace, path: &str, ceiling: R) -> Result<BindingSource, Error> {
    let (here, below) = (ceiling.directory_operations(), ceiling);
    let source = format!("/Volumes/Root{path}");
    let dir = Owned::new(open_directory_from(&source, view.handle(), HandleID::NONE, here, below)?);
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

pub fn await_ready(event: &Owned, process: &Process) -> Result<(), Error> {
    let deadline = get_monotonic_time()?.saturating_add(READY_TIMEOUT_NS);
    let mut waiter = Waiter::new().on(event.id(), vstd::ready::SIGNAL).on(process.handle(), Signal::TERMINATED);

    if waiter.wait_until(deadline)? == 0 {
        let _ = process.send_kill();
        return Err(Error::unknown("timed out waiting for readiness".into()));
    }
    // a provider that announced and then died is not serving, so check termination first
    if waiter.ready(1) {
        let info = process.info()?;
        return Err(Error::unknown(format!("exited before ready: {} (status {})", info.short_status(), info.status_code())));
    }
    Ok(())
}

pub fn connect_log(view: &Namespace) -> Result<SystemLog, Error> {
    let portal = Owned::open(view, "/Services/Log", R::READ)?;
    let session = vstd::portal::connect(portal.id(), CAP_LOGGER, R::WRITE)?;
    Ok(SystemLog::from_handle(session.into_id()))
}

pub fn service_binding(view: &Namespace, name: &str) -> Result<Binding, Error> {
    let path = format!("/Services/{name}");
    let handle = Owned::open(view, &path, R::READ).map_err(|error| error.context(format_args!("binding service '{name}'")))?;
    Ok(Binding {
        delegation: Delegation::Inheritable,
        at: AbsPath::new(&path)?,
        source: BindingSource::Object { handle, rights: R::READ },
    })
}

pub fn device_binding(view: &Namespace, name: &str, at: &str, rights: R) -> Result<Binding, Error> {
    let path = format!("/Devices/{name}");
    let handle = Owned::open(view, &path, rights).map_err(|error| error.context(format_args!("binding device '{name}'")))?;
    Ok(Binding {
        delegation: Delegation::Inheritable,
        at: AbsPath::new(at)?,
        source: BindingSource::Object { handle, rights },
    })
}
