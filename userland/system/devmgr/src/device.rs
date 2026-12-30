use std::cell::Cell;

use vconfig::drivers::DeviceClass;
use vespertine_abi::tag::{
    CAP_DRIVER_DEVICE,
    CAP_READY,
    CAP_SERVICE_SERVE,
};
use vespertine_abi::{
    AccessRights as R,
    DeviceNodeId,
};
use vstd::device::Device;
use vstd::event::Event;
use vstd::exec::{
    Exec,
    Program,
    Resume,
};
use vstd::fs::{
    link_object,
    open_directory_from,
    unlink_object,
};
use vstd::portal::{
    create_service_portal,
    set_activatable,
};
use vstd::{
    Handle,
    Process,
    StdResult,
    env,
};
use vsys::sys_duplicate;

use crate::definition::Driver;

pub struct Child {
    pub process: Process,
    pub ready: Event,
}

pub struct ManagedDevice {
    pub node: DeviceNodeId,
    pub driver: String,
    pub class: DeviceClass,
    /// its name in the class directory, reserved while this record exists
    pub entry: String,
    bundle: String,
    portal: Handle,
    published: Cell<bool>,
}

pub fn open_class(class: DeviceClass) -> StdResult<Handle> {
    let path = format!("/Devices/{}", class.directory());
    let rights = R::TRAVERSE | R::LIST | R::CREATE | R::REMOVE;
    Ok(Handle::from_id(open_directory_from(&path, env::root(), env::cwd(), rights, R::new())?))
}

impl ManagedDevice {
    pub fn new(node: DeviceNodeId, driver: &Driver, entry: String) -> StdResult<Self> {
        let portal = create_service_portal()?;
        set_activatable(portal.id(), true)?;
        Ok(Self {
            node,
            driver: driver.name.clone(),
            class: driver.class,
            entry,
            bundle: driver.bundle.clone(),
            portal,
            published: Cell::new(false),
        })
    }

    /// takes the device by value: it is only released once no handle to it is left
    pub fn launch(&self, device: Device) -> StdResult<Child> {
        let ready = Event::create()?;
        let process = Exec::new(Program::System(&self.bundle))
            .inherit_sink()
            .inherit_report()
            .offer(CAP_DRIVER_DEVICE, &device, R::READ | R::WRITE | R::MUTATE)
            .offer(CAP_SERVICE_SERVE, &self.portal, R::MUTATE)
            .offer(CAP_READY, &ready, R::MUTATE)
            .launch(Resume::Normal)?;
        Ok(Child { process, ready })
    }

    pub fn publish(&self) -> StdResult<()> {
        if self.published.get() {
            return Ok(());
        }
        let connect_only = Handle::from_id(sys_duplicate(self.portal.id(), R::READ, R::new())?);
        link_object(open_class(self.class)?.id(), &self.entry, connect_only.id())?;
        self.published.set(true);
        Ok(())
    }

    /// removes the name and fails waiting clients
    pub fn withdraw(&self) -> StdResult<()> {
        set_activatable(self.portal.id(), false)?;
        if self.published.replace(false) {
            unlink_object(open_class(self.class)?.id(), &self.entry)?;
        }
        Ok(())
    }
}
