use alloc::sync::Arc;

use vespertine_abi::{
    AccessRights as R, HandleID, LocalOp, THREAD_NAME_LEN_MAX,
};

use crate::cpu::NUM_CORES;
use crate::executor::async_sleep::{
    sleep_async_ns,
    sleep_until_ticks,
};
use crate::object::InvocationResult;
use crate::object::event::Event;
use crate::object::invoke::{
    InvocationError,
    InvokeContext,
};
use crate::object::ipc::pipeline::PacketPipeEnd;
use crate::object::ipc::portal::Portal;
use crate::object::ipc::socket::SocketEndpoint;
use crate::process::{current_process, current_thread};
use crate::process::task_group::TaskGroup;
use crate::random;
use crate::sched::ThreadName;
use crate::time::{
    get_realtime,
    get_uptime_ns,
    uptime_deadline_ticks,
};

fn pack(low: HandleID, high: HandleID) -> usize { (low.0 & 0xffff_ffff) | ((high.0 & 0xffff_ffff) << 32) }

pub async fn invoke(op: LocalOp, ctx: InvokeContext<'_>) -> InvocationResult<usize> {
    let process = current_process().ok_or(InvocationError::InvalidHandle)?;
    match op {
        LocalOp::CreateSocketPair => {
            let (a, b) = SocketEndpoint::new_pair(Some(process.default_pool.state()))?;
            let mut handles = process.handles.write();
            Ok(pack(handles.insert(a, R::READ | R::WRITE), handles.insert(b, R::READ | R::WRITE)))
        },
        LocalOp::CreatePacketPipe => {
            let (source, sink) = PacketPipeEnd::new_pair()?;
            let mut handles = process.handles.write();
            Ok(pack(handles.insert(source, R::READ), handles.insert(sink, R::READ | R::WRITE)))
        },
        LocalOp::CreatePortal { capability, max_rights } => {
            let (portal, accept) = Portal::create(process, capability, max_rights)?;
            let mut handles = process.handles.write();
            Ok(pack(handles.insert(portal, R::READ), handles.insert(accept, R::READ)))
        },
        LocalOp::CreateEvent => {
            let event = Event::new(process.default_pool.state())?;
            Ok(process.handles.write().insert(Arc::new(event), R::READ | R::MUTATE).0)
        },
        LocalOp::GetMonotonicTime => Ok(get_uptime_ns() as usize),
        LocalOp::GetRealTime { s_ptr, ns_ptr } => {
            let (s, ns) = get_realtime();
            unsafe {
                ctx.write_buffer(s_ptr, &s.to_le_bytes())?;
                ctx.write_buffer(ns_ptr, &ns.to_le_bytes())?;
            }
            Ok(0)
        },
        LocalOp::Sleep { ns } => {
            ctx.wait(async move {
                sleep_async_ns(ns).await;
                Ok(())
            })
            .await?;
            Ok(0)
        },
        LocalOp::GetRandom { buffer_ptr, len } => {
            if !random::is_ready() {
                ctx.wait(async {
                    random::wait_ready().await;
                    Ok(())
                })
                .await?;
            }
            let len = len.min(random::MAX_REQUEST);
            random::fill_user(ctx, buffer_ptr, len)?;
            Ok(len)
        },
        LocalOp::CreateTaskGroup => Ok(process.handles.write().insert(TaskGroup::new(), R::READ | R::WRITE | R::MUTATE).0),
        LocalOp::WaitMany { items_ptr, count, deadline_ns } => {
            let timeout = match deadline_ns {
                u64::MAX => None,
                deadline => Some(sleep_until_ticks(uptime_deadline_ticks(usize::try_from(deadline).unwrap_or(usize::MAX)))),
            };
            process.wait_many(ctx, items_ptr, count, timeout).await
        },
        LocalOp::GetCpuCount => Ok(*NUM_CORES),
        LocalOp::GetThreadID => Ok(unsafe { (*current_thread()).thread_id }),
        LocalOp::SetThreadName { name_ptr, name_len } => {
            let mut bytes = [0u8; THREAD_NAME_LEN_MAX];
            let name = bytes.get_mut(..name_len).ok_or(InvocationError::InvalidArgument)?;
            unsafe { ctx.read_buffer(name_ptr, name)? };
            let name = ThreadName::new(name).ok_or(InvocationError::InvalidArgument)?;
            unsafe { (*current_thread()).name = name };
            Ok(0)
        },
        LocalOp::ReplaceHandle { target, source } => {
            // the old object must not be dropped under the table's lock
            let replaced = process.handles.write().replace(target, source)?;
            drop(replaced);
            Ok(0)
        },
        LocalOp::CreateServicePortal => Ok(process.handles.write().insert(Portal::unserved(), R::READ | R::WRITE | R::MUTATE).0),
    }
}
