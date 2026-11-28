use vespertine_abi::{
    AccessRights, FileOp, HandleID, Invocation, ProcInfo, ProcManOp, ProcOp, ProcSignal,
    ProcTermReason, Signal, SpawnCredentials, WaitOp, SYSTEM_USER,
};

use crate::object::invoke::InvokeContext;
use crate::object::ipc::socket::init_ipc_pipeline;
use crate::object::vfs::{kernel_close, kernel_invoke, kernel_walk};

pub(crate) async fn run(pm: HandleID) {
    crate::klogln!(Info, "Test/Guest", "Launch vtest and run all tests");
    let ctx = InvokeContext::kernel();
    let root = HandleID(0);
    let elf = kernel_walk(
        "/Programs/vtest.app/bin/vtest",
        root,
        AccessRights::READ | AccessRights::EXECUTE,
        ctx,
    )
    .await
    .expect("open vtest ELF");

    let (child, output) = spawn_vtest(pm, elf, b"vtest\0all\0", false).await;
    // Drain stdout so adding tests that produce output cannot fill the socket.
    let mut buffer = [0; 256];
    while read_output(output, &mut buffer).await != 0 {}
    let info = wait_for_exit(child).await;
    assert!(
        info.successful(),
        "vtest all failed: {:?}, code {}, detail {}",
        info.term_reason,
        info.term_code,
        info.term_detail,
    );
    kernel_close(child).unwrap();
    kernel_close(output).unwrap();

    crate::klogln!(Info, "Test/Guest", "Run vtest interrupt probe");
    let (child, io) = spawn_vtest(pm, elf, b"vtest\0interrupt\0", true).await;
    kernel_close(elf).unwrap();

    let mut ready = [0];
    let count = read_output(io, &mut ready).await;
    assert_eq!((count, ready), (1, *b"R"), "vtest interrupt probe failed before readiness");

    kernel_invoke(
        child,
        Invocation::Proc(ProcOp::SendSignal { code: ProcSignal::Interrupt as u32 }),
        ctx,
    )
    .await
    .expect("interrupt vtest probe");

    let info = wait_for_exit(child).await;
    assert_eq!(info.term_reason, ProcTermReason::TerminatedBySignal);
    assert_eq!(info.term_code, ProcSignal::Interrupt as u32);
    kernel_close(child).unwrap();
    kernel_close(io).unwrap();

    crate::klogln_serial!("\nVESPERTINE_DIAGNOSTICS_OK");
    unsafe {
        // Wait for COM1's transmitter to drain before shutting down QEMU.
        while hal::io::inb(0x3fd) & 0x40 == 0 {
            core::hint::spin_loop();
        }
        // isa-debug-exit encodes the result as (0x10 << 1) | 1.
        hal::io::outl(0xf4, 0x10);
    }
}

async fn spawn_vtest(
    pm: HandleID,
    elf: HandleID,
    args: &[u8],
    supply_input: bool,
) -> (HandleID, HandleID) {
    let ctx = InvokeContext::kernel();
    let root = HandleID(0);
    let (parent_io, child_io) = init_ipc_pipeline();
    let name = "vtest";
    let spawn = ProcManOp::Spawn {
        name_ptr: name.as_ptr() as usize,
        name_len: name.len(),
        exec_handle: elf,
        root_handle: root,
        root_rights: AccessRights::all(),
        cwd_handle: root,
        cwd_rights: AccessRights::all(),
        source: if supply_input { child_io } else { HandleID(usize::MAX) },
        sink: child_io,
        credentials: SpawnCredentials::User { user: SYSTEM_USER },
        capabilities_ptr: 0,
        capabilities_len: 0,
        args_buffer_ptr: args.as_ptr() as usize,
        args_buffer_len: args.len(),
        start_suspended: false,
    };
    let child = HandleID(
        kernel_invoke(pm, Invocation::ProcessManager(spawn), ctx)
            .await
            .expect("spawn vtest"),
    );
    kernel_close(child_io).unwrap();
    (child, parent_io)
}

async fn read_output(output: HandleID, buffer: &mut [u8]) -> usize {
    kernel_invoke(
        output,
        Invocation::File(FileOp::Read {
            offset: usize::MAX,
            buffer_ptr: buffer.as_mut_ptr() as usize,
            len: buffer.len(),
        }),
        InvokeContext::kernel(),
    )
    .await
    .expect("read vtest output")
}

async fn wait_for_exit(child: HandleID) -> ProcInfo {
    let ctx = InvokeContext::kernel();
    kernel_invoke(child, Invocation::Wait(WaitOp::One(Signal::TERMINATED)), ctx)
        .await
        .expect("wait for vtest");

    let mut info = ProcInfo::zeroed();
    kernel_invoke(
        child,
        Invocation::Proc(ProcOp::GetInfo { info_ptr: (&mut info as *mut ProcInfo) as usize }),
        ctx,
    )
    .await
    .expect("inspect vtest exit");
    info
}
