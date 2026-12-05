use alloc::sync::Arc;

use alloc::vec::Vec;
use vespertine_abi::tag::{
    CAP_BOOT_CLOCK_BROKER, CAP_BOOT_FRAMEBUFFER, CAP_BOOT_MEMORY_MANAGER, CAP_BOOT_PORTAL_BROKER, CAP_BOOT_SERVICES_TREE, CAP_BOOT_SOCKET_BROKER, CAP_BOOT_SYSINFO_BROKER, CAP_BOOT_VOLUME, CAP_CLOCK, CAP_PORTAL_FACTORY, CAP_PROCMAN, CAP_SERVICE_PUBLISH, CAP_SOCKFAC, CAP_SYSINFO,
};
use vespertine_abi::{
    AccessRights, CapabilityGrant, CapabilityID, HandleID,
};

use crate::drivers::video::init_framebuffer;
use crate::klogln;
use crate::object::broker::Broker;
use crate::object::clock::Clock;
use crate::object::fs::directory::*;
use crate::object::invoke::InvocationError;
use crate::object::ipc::portal::PortalFactory;
use crate::object::ipc::socket::SocketFactory;
use crate::object::memman::MemoryManager;
use crate::object::mount::mount;
use crate::object::namespace::{
    SubtreeGrant, kernel_namespace_authority, resolve_kernel_object,
};
use crate::object::obj::KernelObject;
use crate::object::system::System;
use crate::object::vfs::{
    kernel_register_obj,
    kernel_root_location,
    link_kernel_object,
    mount_kernel_object,
};
use crate::object::volume::{Volume, VolumeIdentity};
use crate::process::procman::ProcessManager;
use crate::storage::blockdev::AsyncBlockDevice;
use crate::storage::fs::{
    Ext2Backend, FilesystemStats, mount_ext2_rootfs,
};
use crate::storage::partition::gpt::{GptPartition, GptTable};
use crate::sync::KernelOnceCell;

pub static BLOCK_DEVICE: KernelOnceCell<Arc<dyn AsyncBlockDevice>> = KernelOnceCell::new();
pub static ROOTFS_STATS: KernelOnceCell<Arc<dyn FilesystemStats>> = KernelOnceCell::new();

pub struct BootVolumes {
    pub system: HandleID,
    pub workspace: Option<HandleID>,
}

fn boot_grant(capability: CapabilityID, object: Arc<dyn KernelObject>, rights: AccessRights) -> CapabilityGrant {
    CapabilityGrant { id: kernel_register_obj(object, rights), rights, capability }
}

pub async fn init_vfs() -> Vec<CapabilityGrant> {
    let root = kernel_root_location().directory();
    let system = Arc::new(Directory::new());
    let services = Arc::new(Directory::new());

    // bootstrapping so hesper can have procmanager to spawn processes
    link_kernel_object(root.clone(), "System", system.clone())
        .await
        .expect("Failed to link /System");
    link_kernel_object(system, "Services", services.clone())
        .await
        .expect("Failed to link /System/Services");

    let mut procman_broker = Broker::new();
    procman_broker.publish(
        CAP_PROCMAN,
        Arc::new(ProcessManager {}),
        AccessRights::READ | AccessRights::LIST | AccessRights::CREATE | AccessRights::EXECUTE,
    );
    link_kernel_object(services.clone(), "ProcManager", Arc::new(procman_broker))
        .await
        .expect("Failed to publish ProcManager");

    // discover system partition
    let blockdev = BLOCK_DEVICE.get()
        .expect("[FATAL] No block device found for primary storage");
    let gpt = GptTable::parse(blockdev.clone())
        .await
        .expect("[FATAL] Failed to read the GPT partition table");
    let partition = gpt.partitions.into_iter().next()
        .expect("[FATAL] No system partition");

    let backend = Arc::new(Ext2Backend::new(partition));
    let volume = Volume::new(backend, AccessRights::all());

    let mut clock = Broker::new();
    clock.publish(CAP_CLOCK, Arc::new(Clock {}), AccessRights::READ | AccessRights::WRITE);

    let mut sysinfo = Broker::new();
    sysinfo.publish(CAP_SYSINFO, Arc::new(System {}), AccessRights::READ);

    let mut socket = Broker::new();
    socket.publish(CAP_SOCKFAC, Arc::new(SocketFactory {}), AccessRights::CREATE);

    let mut portal = Broker::new();
    portal.publish(CAP_PORTAL_FACTORY, Arc::new(PortalFactory), AccessRights::CREATE);

    let service_dir = Arc::new(Directory::new());
    let service_tree = Arc::new(SubtreeGrant::new(VolumeIdentity::new(), service_dir.clone()));
    let service_lookup = AccessRights::TRAVERSE | AccessRights::LIST | AccessRights::READ;

    alloc::vec![
        boot_grant(CAP_BOOT_VOLUME, volume, AccessRights::CREATE),
        boot_grant(CAP_BOOT_CLOCK_BROKER, Arc::new(clock), AccessRights::READ),
        boot_grant(CAP_BOOT_SYSINFO_BROKER, Arc::new(sysinfo), AccessRights::READ),
        boot_grant(CAP_BOOT_SOCKET_BROKER, Arc::new(socket), AccessRights::READ),
        boot_grant(CAP_BOOT_PORTAL_BROKER, Arc::new(portal), AccessRights::READ),
        boot_grant(CAP_BOOT_MEMORY_MANAGER, Arc::new(MemoryManager {}), AccessRights::all()),
        boot_grant(CAP_BOOT_FRAMEBUFFER, Arc::new(init_framebuffer()), AccessRights::all()),
        boot_grant(CAP_BOOT_SERVICES_TREE, service_tree, service_lookup),
        boot_grant(CAP_SERVICE_PUBLISH, service_dir, AccessRights::CREATE),
    ]
}
