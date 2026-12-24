use alloc::format;
use alloc::vec::Vec;

use vespertine_abi::tag::{
    CAP_DEVICE_PUBLISH,
    CAP_DRIVER_DEVICE,
    CAP_READY,
};
use vespertine_abi::{
    AccessRights as R,
    Delegation,
    DeviceNodeFlags,
    DeviceNodeId,
    ProcSignalSet,
};
use vstd::Process;
use vstd::device::{
    DeviceInventory,
    DeviceNodeExt,
};
use vstd::exec::Namespace;
use vstd::fs::resolve_from;
use vstd::log::SystemLog;
use vstd::prelude::*;
use vsys::{
    sys_device_acquire,
    sys_duplicate,
};

use crate::boot::{
    BootCaps,
    Running,
    await_ready,
    create_pool,
    readiness,
    service_binding,
};
use crate::construct::{
    AbsPath,
    ChildSpec,
    Image,
    Slot,
    Stdio,
    View,
    construct,
};
use crate::handle::Owned;
use crate::issue;
const MIB: usize = 1024 * 1024;

struct DriverMatch {
    vendor: u16,
    device: u16,
    driver: &'static str,
    memory: usize,
}

// this is a temp shim until devicemanager is built
const DRIVERS: &[DriverMatch] = &[DriverMatch { vendor: 0x8086, device: 0x10d3, driver: "e1000e", memory: 16 * MIB }];

pub fn start_drivers(caps: &BootCaps, view: &Namespace, log: &SystemLog) -> Result<Vec<Running>, Error> {
    let inventory = DeviceInventory::borrow_handle(caps.dev_inventory);
    let mut running = Vec::new();
    for node in inventory.nodes()? {
        if node.flags.contains(DeviceNodeFlags::KERNEL_OWNED) {
            continue;
        }
        let Some((vendor, device)) = node.pci_ids() else { continue };
        let Some(entry) = DRIVERS.iter().find(|d| d.vendor == vendor && d.device == device) else { continue };

        let link = format!("Link{}", running.len());
        match start_driver(caps, view, entry, node.id, &link) {
            Ok(process) => running.push(Running { name: format!("{}@{:x}", entry.driver, node.id.0), process }),
            Err(error) => {
                let message = format!("dawn: driver '{}' for {vendor:04x}:{device:04x} failed: {error:?}", entry.driver);
                println!("[WARN] {message}");
                let _ = log.warn(&message);
            },
        }
    }
    Ok(running)
}

fn start_driver(caps: &BootCaps, view: &Namespace, entry: &DriverMatch, node: DeviceNodeId, link: &str) -> Result<Process, Error> {
    let device = Owned::new(sys_device_acquire(caps.dev_inventory, node)?);
    let publisher = Owned::new(sys_duplicate(caps.device_publish, R::CREATE, R::new())?);

    let executable = format!("/Volumes/Root/System/Drivers/{}", entry.driver);
    let executable = Owned::new(resolve_from(&Path::new(&executable), view.handle(), HandleID::NONE, R::READ | R::EXECUTE)?);

    let (event, ready) = readiness()?;
    let process = construct(
        caps.procman,
        ChildSpec {
            name: entry.driver.into(),
            exec_path: None,
            image: Image::Static(executable),
            identity: issue::system(),
            pool: create_pool(caps.memory, entry.memory)?,
            view: View::Build { bindings: vec![service_binding(view, "Log")?], cwd: AbsPath::new("/")?, cwd_below: R::new() },
            slots: vec![
                Slot {
                    tag: CAP_DRIVER_DEVICE,
                    handle: device,
                    rights: R::READ | R::WRITE | R::MUTATE,
                    descendant_rights: R::new(),
                    delegation: Delegation::Local,
                },
                Slot {
                    tag: CAP_DEVICE_PUBLISH,
                    handle: publisher,
                    rights: R::CREATE,
                    descendant_rights: R::new(),
                    delegation: Delegation::Local,
                },
                Slot { tag: CAP_READY, handle: ready, rights: R::MUTATE, descendant_rights: R::new(), delegation: Delegation::Local },
            ],
            stdio: Stdio { source: None, sink: None, report: Owned::duplicate(env::report(), R::WRITE)? },
            invocation_name: entry.driver.into(),
            args: vec![link.into()],
            image_env: Vec::new(),
            startup: Vec::new(),
            caught: ProcSignalSet::EMPTY,
            suspended: false,
            task_group: None,
        },
    )?;
    await_ready(&event, &process)?;
    Ok(process)
}
