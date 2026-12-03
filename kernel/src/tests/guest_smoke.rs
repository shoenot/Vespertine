use vespertine_abi::{
    AccessRights,
    FileOp,
    HandleID,
    Invocation,
    ProcInfo,
    ProcManOp,
    ProcOp,
    ProcSignal,
    ProcTermReason,
    SYSTEM_USER,
    Signal,
    SpawnCredentials,
    WaitOp,
};

use crate::object::invoke::InvokeContext;
use crate::object::ipc::pipeline::PacketPipeEnd;
use crate::object::ipc::socket::init_ipc_pipeline;
use crate::object::vfs::{
    kernel_close,
    kernel_invoke,
    kernel_walk,
};

pub(crate) async fn run(pm: HandleID, keyboard: HandleID) {
    crate::klogln!(Info, "Test/Guest", "Launch vtest and run all tests");
    let ctx = InvokeContext::kernel();
    let root = HandleID(0);
    let elf =
        kernel_walk("/Programs/vtest.app/bin/vtest", root, AccessRights::READ | AccessRights::EXECUTE, ctx).await.expect("open vtest ELF");

    let (child, output) = spawn_vtest(pm, elf, b"vtest\0all\0", ProbeInput::None).await;
    // Drain stdout so adding tests that produce output cannot fill the socket.
    let mut buffer = [0; 256];
    while read_output(output, &mut buffer).await != 0 {}
    let info = wait_for_exit(child).await;
    assert!(info.successful(), "vtest all failed: {:?}, code {}, detail {}", info.term_reason, info.term_code, info.term_detail,);
    kernel_close(child).unwrap();
    kernel_close(output).unwrap();

    crate::klogln!(Info, "Test/Guest", "Run vtest interrupt probe");
    let (child, io) = spawn_vtest(pm, elf, b"vtest\0interrupt\0", ProbeInput::Loopback).await;

    let mut ready = [0];
    let count = read_output(io, &mut ready).await;
    assert_eq!((count, ready), (1, *b"R"), "vtest interrupt probe failed before readiness");

    kernel_invoke(child, Invocation::Proc(ProcOp::SendSignal { code: ProcSignal::Interrupt as u32 }), ctx)
        .await
        .expect("interrupt vtest probe");

    let info = wait_for_exit(child).await;
    assert_eq!(info.term_reason, ProcTermReason::TerminatedBySignal);
    assert_eq!(info.term_code, ProcSignal::Interrupt as u32);
    kernel_close(child).unwrap();
    kernel_close(io).unwrap();

    check_thread_lifecycle(pm, elf).await;
    check_keyboard(pm, elf, keyboard).await;
    kernel_close(elf).unwrap();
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

async fn check_keyboard(pm: HandleID, elf: HandleID, keyboard: HandleID) {
    let (child, output) = spawn_vtest(pm, elf, b"vtest\0keyboard\0", ProbeInput::Handle(keyboard)).await;
    let mut ready = [0];
    assert_eq!(read_output(output, &mut ready).await, 1);
    assert_eq!(ready, *b"R");
    crate::klogln_serial!("VESPERTINE_DIAGNOSTICS_KEYBOARD_READY");
    assert!(wait_for_exit(child).await.successful(), "vtest keyboard probe failed");
    kernel_close(child).unwrap();
    kernel_close(output).unwrap();
    crate::klogln!(Info, "Test/Guest", "Keyboard press and release reached vtest");
}

enum ProbeInput {
    None,
    Loopback,
    Handle(HandleID),
}

async fn spawn_vtest(pm: HandleID, elf: HandleID, args: &[u8], input: ProbeInput) -> (HandleID, HandleID) {
    let ctx = InvokeContext::kernel();
    let root = HandleID(0);
    let (parent_io, child_io) = if matches!(input, ProbeInput::None) {
        let (source, sink) = PacketPipeEnd::new_pair().expect("create vtest output pipe");
        let proc = crate::process::current_process().expect("current process for vtest output");
        let mut handles = proc.handles.write();
        let source = handles.insert(source, AccessRights::READ);
        let sink = handles.insert(sink, AccessRights::WRITE);
        (source, sink)
    } else {
        init_ipc_pipeline()
    };
    let name = "vtest";
    let spawn = ProcManOp::Spawn {
        name_ptr: name.as_ptr() as usize,
        name_len: name.len(),
        exec_handle: elf,
        root_handle: root,
        root_rights: AccessRights::all(),
        cwd_handle: root,
        cwd_rights: AccessRights::all(),
        source: match input {
            ProbeInput::None => HandleID(usize::MAX),
            ProbeInput::Loopback => child_io,
            ProbeInput::Handle(handle) => handle,
        },
        sink: child_io,
        credentials: SpawnCredentials::User { user: SYSTEM_USER },
        capabilities_ptr: 0,
        capabilities_len: 0,
        args_buffer_ptr: args.as_ptr() as usize,
        args_buffer_len: args.len(),
        env_buffer_ptr: 0,
        env_buffer_len: 0,
        start_suspended: false,
    };
    let child = HandleID(kernel_invoke(pm, Invocation::ProcessManager(spawn), ctx).await.expect("spawn vtest"));
    kernel_close(child_io).unwrap();
    (child, parent_io)
}

async fn read_output(output: HandleID, buffer: &mut [u8]) -> usize {
    kernel_invoke(
        output,
        Invocation::File(FileOp::Read { offset: usize::MAX, buffer_ptr: buffer.as_mut_ptr() as usize, len: buffer.len() }),
        InvokeContext::kernel(),
    )
    .await
    .expect("read vtest output")
}

async fn wait_for_exit(child: HandleID) -> ProcInfo {
    let ctx = InvokeContext::kernel();
    kernel_invoke(child, Invocation::Wait(WaitOp::One(Signal::TERMINATED)), ctx).await.expect("wait for vtest");

    inspect_child(child).await
}

async fn inspect_child(child: HandleID) -> ProcInfo {
    let ctx = InvokeContext::kernel();
    let mut info = ProcInfo::zeroed();
    kernel_invoke(child, Invocation::Proc(ProcOp::GetInfo { info_ptr: (&mut info as *mut ProcInfo) as usize }), ctx)
        .await
        .expect("inspect vtest exit");
    info
}

fn lifecycle_counts(proc: &crate::process::ProcessControlBlock) -> (usize, usize, usize, usize) {
    let handles = proc.handles.read().entries.len();
    let slot = proc.vmm.read();
    let (vmas, guards) = slot.as_ref().expect("live guest VMM").diagnostic_stack_layout();
    (handles, vmas, guards, proc.memory.snapshot().reserved_bytes)
}

async fn check_thread_lifecycle(pm: HandleID, elf: HandleID) {
    use crate::executor::async_sleep::sleep_async;
    use crate::process::find_process;
    use crate::time::{
        get_time,
        ns_to_ticks,
    };

    let (child, io) = spawn_vtest(pm, elf, b"vtest\0threads-probe\0", ProbeInput::Loopback).await;
    let proc = find_process(inspect_child(child).await.pid).expect("live vtest process");
    let mut baseline: Option<(usize, usize, usize, usize)> = None;

    for phase in [b'B', b'S', b'J'].into_iter().chain(core::iter::repeat_n(b'D', 32)) {
        let mut byte = [0];
        assert_eq!(read_output(io, &mut byte).await, 1);
        assert_eq!(byte[0], phase);
        let deadline = get_time().saturating_add(ns_to_ticks(5_000_000_000));
        while phase != b'S' && proc.diagnostic_unreaped_threads() != 1 {
            assert!(get_time() < deadline, "thread reaper did not quiesce");
            sleep_async(10).await;
        }

        let counts = lifecycle_counts(&proc);
        if let Some(before) = baseline {
            if phase == b'S' {
                let page = crate::memory::PAGE_SIZE_4K;
                let extra = (64 * 1024 + page) + (512 * 1024) + (2 * page);
                assert_eq!(counts, (before.0 + 2, before.1 + 4, before.2 + 2, before.3 + extra));
                crate::klogln!(Info, "Test/Guest", "Mixed stack sizes and guard pages accounted");
            } else {
                assert_eq!(counts, before, "vtest thread phase {}", phase as char);
            }
        } else {
            baseline = Some(counts);
        }

        let ack = [phase];
        let written = kernel_invoke(
            io,
            Invocation::File(FileOp::Write { offset: usize::MAX, buffer_ptr: ack.as_ptr() as usize, len: ack.len() }),
            InvokeContext::kernel(),
        )
        .await
        .unwrap();
        assert_eq!(written, 1);
    }

    assert!(wait_for_exit(child).await.successful());
    kernel_close(child).unwrap();
    kernel_close(io).unwrap();
    crate::klogln!(Info, "Test/Guest", "256 joins and 256 detaches returned to baseline");
}
