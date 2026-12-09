//! Boot diagnostics shared across kernel subsystems.
//! Subsystem tests that need private internals live beside their implementation.

mod file_cache;
mod futex;
mod memory;
mod objects;
mod scheduler;
mod shootdown;
pub(crate) mod support;
mod thread_lifetime;

pub(crate) use shootdown::{
    run_ap as run_ap_shootdown,
    run_bsp as run_bsp_shootdown,
};
pub(crate) use thread_lifetime::{
    note_deferred as note_thread_reap_deferred,
    note_freed as note_thread_reaped,
    run as run_thread_lifetime_tests,
};

pub(crate) fn run_pre_vfs_tests() {
    crate::klogln!(Info, "Tests", "Starting pre-VFS diagnostics");
    scheduler::run();
    crate::executor::run_diagnostic_tests();
    crate::object::ipc::socket::run_diagnostic_tests();
    crate::object::ipc::portal::run_diagnostic_tests();
    futex::run();
    crate::drivers::virtio::blk::run_diagnostic_tests();
    memory::run();
    crate::klogln!(Info, "Tests", "Pre-VFS diagnostics passed");
}

pub(crate) async fn run_post_vfs_tests(pm: vespertine_abi::HandleID, volume: vespertine_abi::HandleID) {
    crate::klogln!(Info, "Tests", "Starting post-VFS diagnostics");
    let disk = support::disk_view(pm, volume).await;
    objects::run(disk).await;
    crate::object::vfs::kernel_close(disk).expect("close the diagnostics disk view");
    crate::object::namespace::resolver::tests::run().await;
    file_cache::run().await;
    crate::klogln!(Info, "Tests", "Post-VFS diagnostics passed");
}
