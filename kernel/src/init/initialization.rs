use alloc::sync::Arc;

use vespertine_abi::op::ProcManOp;
use vespertine_abi::tag::{
    CAP_BOOT_VOLUME, CAP_PROCMAN, CAP_SERIAL_WRITE,
};
use vespertine_abi::{
    AccessRights,
    BrokerOp,
    CapabilityGrant,
    HandleID,
    Invocation,
    SYSTEM_USER,
    SpawnCredentials,
};

use crate::cpu::current_core_mut;
use crate::drivers::keyboard::kbd_processor_thread;
use crate::drivers::logger::ScreenWriter;
use crate::drivers::serial::SerialDevice;
use crate::executor::{
    Executor,
    executor_thread,
};
use crate::init::vfs_init::{
    init_vfs,
};
use crate::object::fs::file::FileObj;
use crate::object::invoke::InvokeContext;
use crate::object::ipc::socket::init_ipc_pipeline;
use crate::object::vfs::{
    kernel_close,
    kernel_invoke,
    kernel_register_obj,
    kernel_walk,
};
use crate::sched::dispatch::spawn_kernel_thread;
use crate::sched::priority::ThreadPriority;
use crate::sched::reap::reaper_daemon;
#[cfg(feature = "diagnostics")]
use crate::tests;
use crate::{
    KERNEL_PROCESS,
    klogln,
    terminate_thread,
};

// Kernel initialization tasks

// Init function dispatcher
pub extern "C" fn initializer(_arg: usize) -> ! {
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
    executor.spawn(async move {
        let mut capabilities = init_vfs().await;
        let serial_rights = AccessRights::READ | AccessRights::CREATE;
        let serial_handle = kernel_register_obj(Arc::new(SerialDevice), serial_rights);
        capabilities.push(CapabilityGrant {
            id: serial_handle,
            rights: serial_rights,
            capability: CAP_SERIAL_WRITE,
        });

        #[cfg(feature = "diagnostics")]
        tests::run_post_vfs_tests().await;

        let pm_broker_handle = kernel_walk("/System/Services/ProcManager", HandleID(0), AccessRights::READ, InvokeContext::kernel())
            .await
            .expect("[FATAL] No Process Manager broker found");

        let pm_handle = HandleID(
            kernel_invoke(
                pm_broker_handle,
                Invocation::Broker(BrokerOp::Request {
                    capability: CAP_PROCMAN,
                    requested_rights: AccessRights::CREATE | AccessRights::READ | AccessRights::WRITE | AccessRights::EXECUTE,
                }),
                InvokeContext::kernel(),
            )
            .await
            .expect("[FATAL] Failed to request Process Manager capability"),
        );
        let _ = kernel_close(pm_broker_handle);

        #[cfg(feature = "host-diagnostics")]
        tests::run_guest_smoke(pm_handle, kbd_source_handle).await;
        let image = hal::boot::initrd().expect("[FATAL] Expected one boot module containing Hesper");
        assert!(image.starts_with(b"\x7fELF"), "[FATAL] Hesper initrd does not contain an ELF");

        let exec_handle = kernel_register_obj(Arc::new(FileObj::new(image.as_ptr(), image.len())), AccessRights::READ | AccessRights::EXECUTE);
        let screen_handle = kernel_register_obj(Arc::new(ScreenWriter {}), AccessRights::WRITE);

        let name = "Hesper";
        let root_handle = HandleID(0);
        let root_rights = AccessRights::all();

        let spawn_op = ProcManOp::Spawn {
            name_len: name.len(),
            name_ptr: name.as_ptr() as usize,
            exec_handle,
            root_handle,
            root_rights,
            cwd_handle: root_handle,
            cwd_rights: root_rights,
            source: kbd_source_handle,
            sink: screen_handle,
            credentials: SpawnCredentials::User { user: SYSTEM_USER },
            capabilities_ptr: capabilities.as_ptr() as usize,
            capabilities_len: capabilities.len(),
            args_buffer_ptr: 0,
            args_buffer_len: 0,
            env_buffer_ptr: 0,
            env_buffer_len: 0,
            start_suspended: false,
        };

        let hesper_handle = HandleID(
            kernel_invoke(
                pm_handle,
                Invocation::ProcessManager(spawn_op),
                InvokeContext::kernel(),
            )
            .await
            .expect("[FATAL] Failed to spawn Hesper from initrd"),
        );

        for grant in capabilities {
            kernel_close(grant.id).expect("close initializer's startup grant");
        }
        kernel_close(exec_handle).expect("close initializer's Hesper executable");
        kernel_close(screen_handle).expect("close initializer's screen handle");
        kernel_close(kbd_source_handle).expect("close initializer's keyboard source");
        kernel_close(pm_handle).expect("close initializer's ProcManager handle");
        kernel_close(hesper_handle).expect("close initializer's Hesper process handle");

        klogln!(Info, "Boot", "Spawned Hesper from initrd");
    });
    terminate_thread!();
}
