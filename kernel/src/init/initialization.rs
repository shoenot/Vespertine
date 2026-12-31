use alloc::sync::Arc;
use alloc::vec::Vec;

use vespertine_abi::op::ProcManOp;
use vespertine_abi::tag::{
    CAP_SERIAL_WRITE,
    *,
};
use vespertine_abi::{
    AccessRights as R,
    CapabilityGrant,
    CapabilityID,
    ChannelGrant,
    Delegation,
    GrantMode,
    GrantRequest,
    HandleID,
    ImageRequest,
    Invocation,
    ProcSignalSet,
    RootMode,
    SYSTEM_USER,
    SpawnCredentials,
    SpawnRequest,
};
use vespertine_common::once::KernelOnceCell;
use vpacket::volume::VolumeInfo;

use crate::cpu::current_core_mut;
use crate::drivers::keyboard::kbd_processor_thread;
use crate::drivers::logger::ScreenWriter;
use crate::drivers::serial::create_serial_sink;
use crate::drivers::video::init_framebuffer;
use crate::executor::{
    Executor,
    executor_thread,
};
use crate::init::tar;
use crate::object::fs::directory::Directory;
use crate::object::fs::file::FileObj;
use crate::object::invoke::InvokeContext;
use crate::object::ipc::socket::init_ipc_pipeline;
use crate::object::log::LogRing;
use crate::object::memman::MemoryManager;
use crate::object::mempool::MemPool;
use crate::object::namespace::resolver::adapter::BackingGrant;
use crate::object::pseudo::{
    Null,
    Random,
};
use crate::object::vfs::{
    kernel_close,
    kernel_invoke,
    kernel_register_obj,
};
use crate::object::volume::{
    Volume,
    VolumeInventory,
};
use crate::object::{
    HandleEntry,
    device,
};
use crate::process::procman::ProcessManager;
use crate::process::{
    INIT_PID,
    ProcessControlBlock,
    current_process,
};
use crate::random::reseed_task;
use crate::sched::dispatch::spawn_kernel_thread;
use crate::sched::priority::ThreadPriority;
use crate::sched::reap::reaper_daemon;
use crate::storage::blockdev::AsyncBlockDevice;
use crate::storage::fs::Ext2Backend;
use crate::storage::fs::backing::Rights;
use crate::storage::partition::gpt::GptTable;
#[cfg(feature = "diagnostics")]
use crate::tests;
use crate::{
    KERNEL_PROCESS,
    klogln,
    terminate_thread,
};

pub static BLOCK_DEVICE: KernelOnceCell<Arc<dyn AsyncBlockDevice>> = KernelOnceCell::new();

pub extern "C" fn initializer(_arg: usize) -> ! {
    let init_pool = kernel_register_obj(Arc::new(MemPool::new(None, None)), R::WRITE);
    #[cfg(feature = "diagnostics")]
    tests::run_pre_vfs_tests();

    spawn_kernel_thread(reaper_daemon as *const () as usize, 0, ThreadPriority::REAPER, KERNEL_PROCESS.clone());

    #[cfg(feature = "diagnostics")]
    tests::run_thread_lifetime_tests();

    // socket pair for keyboard
    let (kbd_source_handle, kbd_sink_handle) = init_ipc_pipeline();
    spawn_kernel_thread(kbd_processor_thread as *const () as usize, kbd_sink_handle.0, ThreadPriority::HIGH, KERNEL_PROCESS.clone());

    spawn_kernel_thread(executor_thread as *const () as usize, 0, ThreadPriority::MEDIUM, KERNEL_PROCESS.clone());

    let executor = Executor::new();
    executor.spawn(reseed_task());
    executor.spawn(async move {
        let procman = Arc::new(ProcessManager {});
        let pm_handle = kernel_register_obj(procman.clone(), R::READ | R::CREATE | R::EXECUTE);
        let mut capabilities = init_vfs(procman).await;
        capabilities.push(boot_grant(CAP_SERIAL_WRITE, HandleEntry::direct(create_serial_sink(), R::WRITE), Delegation::Inheritable));
        #[cfg(feature = "diagnostics")]
        tests::run_post_vfs_tests().await;

        let archive = hal::boot::initrd().expect("[FATAL] Missing boot archive");
        let (_, image) = tar::files(archive).find(|(path, _)| *path == "dawn").expect("[FATAL] Boot archive does not contain Dawn");
        let boot_files = Arc::new(Directory::new());
        for (path, bytes) in tar::files(archive) {
            boot_files.add_file(path, bytes).expect("[FATAL] Boot archive has an invalid path");
        }
        let ceiling = R::TRAVERSE | R::LIST | R::READ | R::EXECUTE;
        let boot_tree = BackingGrant::issued(&boot_files, None, Rights::for_tree(ceiling)).await.expect("boot files tree");
        capabilities.push(boot_grant(CAP_BOOT_FILES, boot_tree.into_entry(), Delegation::Inheritable));

        let exec_handle = kernel_register_obj(Arc::new(FileObj::new(image)), R::READ | R::EXECUTE);
        let screen_handle = kernel_register_obj(Arc::new(ScreenWriter {}), R::WRITE);

        let name = "Dawn";
        let root_handle = HandleID(0);
        let root_rights = R::TRAVERSE | R::LIST;

        let request = SpawnRequest {
            root_handle,
            root_rights,
            root_descendant_rights: R::new(),
            cwd_rights: root_rights,
            cwd_descendant_rights: R::new(),
            start_suspended: true,
            credentials: SpawnCredentials::User { user: SYSTEM_USER },
            pool: init_pool,
            root_mode: RootMode::Inherit,
            task_group: ChannelGrant::NONE,
            image: ImageRequest {
                name_ptr: name.as_ptr() as usize,
                name_len: name.len(),
                exec_handle,
                interpreter: HandleID::NONE,
                cwd_handle: HandleID(5),
                source: ChannelGrant::inherit(kbd_source_handle),
                sink: ChannelGrant::inherit(screen_handle),
                report: ChannelGrant::inherit(screen_handle),
                capabilities_ptr: capabilities.as_ptr() as usize,
                capabilities_len: capabilities.len(),
                invocation_name_ptr: name.as_ptr() as usize,
                invocation_name_len: name.len(),
                args_buffer_ptr: 0,
                args_buffer_len: 0,
                env_buffer_ptr: 0,
                env_buffer_len: 0,
                startup_ptr: 0,
                startup_len: 0,
                caught: ProcSignalSet::EMPTY,
                exec_path_ptr: 0,
                exec_path_len: 0,
            },
        };
        let spawn_op = ProcManOp::spawn(&request);

        let dawn_handle = HandleID(
            kernel_invoke(pm_handle, Invocation::ProcessManager(spawn_op), InvokeContext::kernel())
                .await
                .expect("[FATAL] Failed to spawn Dawn from initrd"),
        );

        {
            let proc = current_process().expect("boot process").handles.read().resolve(dawn_handle, R::READ).expect("init process handle");
            let proc = proc.as_any().downcast_ref::<ProcessControlBlock>().expect("spawn returns a process");
            INIT_PID.get_or_init(|| proc.proc_id);
            proc.resume_initial_thread();
        }

        for grant in capabilities {
            kernel_close(grant.id).expect("close initializer's startup grant");
        }
        kernel_close(exec_handle).expect("close initializer's Dawn executable");
        kernel_close(screen_handle).expect("close initializer's screen handle");
        kernel_close(kbd_source_handle).expect("close initializer's keyboard source");
        kernel_close(pm_handle).expect("close initializer's ProcManager handle");
        kernel_close(dawn_handle).expect("close initializer's Dawn process handle");
        kernel_close(init_pool).expect("close initializer's init pool");

        klogln!(Info, "Boot", "Spawned Dawn from initrd");
    });
    terminate_thread!();
}

pub async fn init_vfs(procman: Arc<ProcessManager>) -> Vec<GrantRequest> {
    // discover system partition
    let blockdev = BLOCK_DEVICE.get().expect("[FATAL] No block device found for primary storage");
    let gpt = GptTable::parse(blockdev.clone()).await.expect("[FATAL] Failed to read the GPT partition table");
    let vol_inventory = VolumeInventory::new(gpt.partitions.into_iter().enumerate().map(|(index, partition)| {
        let info = VolumeInfo {
            attachment: index as u64 + 1,
            unique_guid: partition.unique_guid,
            type_guid: partition.type_guid,
            start_sector: partition.start_sector,
            total_sectors: partition.total_sectors,
        };

        let backend = Arc::new(Ext2Backend::new(partition));
        let volume = Volume::new(backend, R::all());
        (info, volume)
    }));
    let services = Arc::new(Directory::new());
    let devices = Arc::new(Directory::new());
    let directory_ops = R::TRAVERSE | R::LIST;

    let dev_inventory = device::inventory();

    let services_tree = BackingGrant::issued(&services, None, Rights::new(directory_ops, R::READ | R::WRITE | R::CREATE))
        .await
        .expect("boot services tree");
    let device_edits = directory_ops | R::CREATE | R::REMOVE;
    let devices_tree = BackingGrant::issued(&devices, None, Rights::new(device_edits, device_edits | R::READ | R::WRITE))
        .await
        .expect("boot devices tree");

    alloc::vec![
        boot_grant(CAP_BOOT_VOLUME_INVENTORY, HandleEntry::direct(vol_inventory, R::READ | R::CREATE), Delegation::Inheritable),
        boot_grant(CAP_BOOT_DEVICE_INVENTORY, HandleEntry::direct(dev_inventory, R::READ | R::CREATE), Delegation::Explicit),
        boot_grant(CAP_BOOT_MEMORY_MANAGER, HandleEntry::direct(Arc::new(MemoryManager {}), R::all()), Delegation::Inheritable),
        boot_grant(CAP_BOOT_FRAMEBUFFER, HandleEntry::direct(Arc::new(init_framebuffer()), R::all()), Delegation::Inheritable),
        boot_grant(CAP_BOOT_SERVICES_TREE, services_tree.into_entry(), Delegation::Inheritable),
        boot_grant(CAP_BOOT_DEVICES_TREE, devices_tree.into_entry(), Delegation::Inheritable),
        boot_grant(CAP_SERVICE_PUBLISH, HandleEntry::direct(services, R::CREATE), Delegation::Inheritable),
        boot_grant(CAP_DEVICE_PUBLISH, HandleEntry::direct(devices, R::CREATE | R::REMOVE), Delegation::Inheritable),
        boot_grant(CAP_PROCMAN, HandleEntry::direct(procman, R::READ | R::LIST | R::CREATE | R::MUTATE), Delegation::Inheritable),
        boot_grant(CAP_LOGGER, HandleEntry::direct(Arc::new(LogRing::new()), R::READ | R::WRITE), Delegation::Explicit),
        boot_grant(CAP_NULL, HandleEntry::direct(Arc::new(Null), R::READ | R::WRITE), Delegation::Inheritable),
        boot_grant(CAP_RANDOM, HandleEntry::direct(Arc::new(Random), R::READ | R::WRITE), Delegation::Inheritable),
    ]
}

pub fn boot_grant(capability: CapabilityID, entry: HandleEntry, delegation: Delegation) -> GrantRequest {
    let rights = entry.authority.rights;
    let descendant_rights = entry.authority.descendant_rights;
    let id = current_process().expect("boot process").handles.write().insert_entry(entry);
    GrantRequest::new(CapabilityGrant { id, rights, descendant_rights, capability }, GrantMode::Explicit, delegation)
}
