use alloc::sync::Arc;
use core::pin::pin;
use core::task::{
    Context,
    Poll,
};
use crate::executor::waiter::AsyncWaiter;

use vespertine_abi::{
    AccessRights,
    CapabilityID,
    Delegation,
    HandleID,
    Invocation,
    PortalOp,
    Signal,
};

use super::{
    Portal,
    PortalSession,
    Server,
    SocketEndpoint,
    current_process,
};
use crate::executor::waiter::{
    TerminationToken,
    wake_all,
};
use crate::object::HandleAuthority;
use crate::object::invoke::{
    InvocationError,
    InvokeContext,
};
use crate::object::obj::{
    HandleEntry,
    KernelObject,
};
use crate::tests::support::counting_waker;

fn assert_connect_rolls_back(drop_reader: bool, expected: InvocationError) {
    let caller = current_process().expect("test process");
    let (reader, writer) = SocketEndpoint::new_pair(None).expect("create socket pair");
    let bus = Arc::clone(&writer.write_bus);
    let queued = bus.inner.lock().buffer.available_space() - 4;
    let filler = alloc::vec![0xa5; queued];
    assert_eq!(bus.inner.lock().buffer.push_slice(&filler), queued);

    let portal = Portal::unserved();
    portal.state.lock().server =
        Some(Server { owner: Arc::downgrade(caller), accept_tx: writer, capability: CapabilityID(1), max_rights: AccessRights::READ });
    let token = TerminationToken::new();
    let initial_handles = caller.handles.read().entries.len();
    let mut connect = portal.invoke(
        Invocation::Portal(PortalOp::Connect { capability: CapabilityID(1), requested_rights: AccessRights::READ }),
        HandleAuthority::local(AccessRights::READ),
        InvokeContext::for_thread(&token),
    );
    let (counter, waker) = counting_waker();
    let mut cx = Context::from_waker(&waker);

    assert_eq!(connect.as_mut().poll(&mut cx), Poll::Pending);
    assert_eq!(caller.handles.read().entries.len(), initial_handles + 3);
    assert_eq!(bus.inner.lock().buffer.len(), queued);

    let reader = if drop_reader {
        drop(reader);
        None
    } else {
        wake_all(token.request_and_take_wakers());
        Some(reader)
    };

    assert_eq!(counter.count(), 1);
    assert_eq!(connect.as_mut().poll(&mut cx), Poll::Ready(Err(expected)));
    assert_eq!(caller.handles.read().entries.len(), initial_handles);
    let mut remaining = alloc::vec![0; queued + 8];
    assert_eq!(bus.inner.lock().buffer.pop_slice(&mut remaining), queued);
    assert_eq!(&remaining[..queued], filler.as_slice());
    drop(reader);
}

fn assert_descendant_attenuation() {
    let caller = current_process().expect("test process");
    let (client, server) = SocketEndpoint::new_pair(None).expect("create socket pair");
    let (sender, receiver) = PortalSession::new_pair(client, server, caller.clone(), caller.clone());
    let source = caller.handles.write().insert_entry(HandleEntry::new(
        caller.clone(),
        HandleAuthority::new(AccessRights::TRAVERSE, AccessRights::READ | AccessRights::WRITE, Delegation::Explicit),
    ));
    let offer = sender.offer(source, AccessRights::TRAVERSE, AccessRights::READ).unwrap();
    assert_eq!(receiver.accept(offer, AccessRights::TRAVERSE, AccessRights::WRITE), Err(InvocationError::AccessDenied),);

    let accepted = HandleID(receiver.accept(offer, AccessRights::TRAVERSE, AccessRights::READ).unwrap());
    let mut handles = caller.handles.write();
    let entry = handles.get(&accepted).expect("accepted handle");
    assert_eq!(entry.authority.rights, AccessRights::TRAVERSE);
    assert_eq!(entry.authority.descendant_rights, AccessRights::READ);
    assert_eq!(entry.authority.delegation, Delegation::Explicit);
    handles.close(accepted).unwrap();
    handles.close(source).unwrap();
}

fn assert_server_replacement() {
    let process = current_process().expect("test process");
    let portal = Portal::unserved();
    let serve = || portal.serve(process, CapabilityID(1), AccessRights::READ);

    let first = serve().unwrap();
    assert_eq!(serve().unwrap_err(), InvocationError::ResourceBusy);
    drop(first);
    serve().unwrap();
}

fn assert_activation() {
    let process = current_process().expect("test process");
    let portal = Portal::unserved();
    let (counter, waker) = counting_waker();
    let mut cx = Context::from_waker(&waker);
    assert!(matches!(pin!(portal.live_server()).poll(&mut cx), Poll::Ready(Err(InvocationError::BrokenPipe))));

    portal.set_activatable(true);
    let mut connecting = pin!(portal.live_server());
    assert!(connecting.as_mut().poll(&mut cx).is_pending());
    assert_eq!(portal.current_signals(), Signal::READABLE);

    let accept = portal.serve(process, CapabilityID(1), AccessRights::READ).unwrap();
    assert_eq!(counter.count(), 1);
    assert_eq!(portal.current_signals(), Signal::CONNECTABLE);
    assert!(matches!(connecting.as_mut().poll(&mut cx), Poll::Ready(Ok(_))));
    drop(accept);

    let mut refused = pin!(portal.live_server());
    assert!(refused.as_mut().poll(&mut cx).is_pending());
    portal.set_activatable(false);
    assert_eq!(counter.count(), 2);
    assert!(matches!(refused.as_mut().poll(&mut cx), Poll::Ready(Err(InvocationError::BrokenPipe))));
}

fn assert_try_connect() {
    let process = current_process().expect("test process");
    let portal = Portal::unserved();
    portal.set_activatable(true);
    let (counter, waker) = counting_waker();
    let try_connect = || {
        let op = PortalOp::TryConnect { capability: CapabilityID(1), requested_rights: AccessRights::READ };
        let mut connect =
            portal.invoke(Invocation::Portal(op), HandleAuthority::local(AccessRights::READ), InvokeContext::kernel());
        connect.as_mut().poll(&mut Context::from_waker(&waker))
    };
    let waiter = AsyncWaiter::new();
    let wait = || portal.register_waiter(Signal::CONNECTABLE, &waiter, &waker).unwrap();

    assert_eq!(portal.current_signals(), Signal(0));
    assert_eq!(try_connect(), Poll::Ready(Err(InvocationError::WouldBlock)));
    wait();
    let accept = portal.serve(process, CapabilityID(1), AccessRights::READ).unwrap();
    assert_eq!((counter.count(), portal.current_signals()), (1, Signal::CONNECTABLE));
    let Poll::Ready(Ok(session)) = try_connect() else { panic!("a served portal refused a connect") };
    process.handles.write().close(HandleID(session)).unwrap();
    drop(accept);

    assert_eq!(try_connect(), Poll::Ready(Err(InvocationError::WouldBlock)));
    wait();
    portal.set_activatable(false);
    assert_eq!((counter.count(), portal.current_signals()), (2, Signal::CONNECTABLE));
    assert_eq!(try_connect(), Poll::Ready(Err(InvocationError::BrokenPipe)));
}

pub(super) fn run() {
    crate::klogln!(Info, "Test/Portal", "Blocked connect rolls back on kill and accept-reader closure");
    assert_descendant_attenuation();
    assert_connect_rolls_back(false, InvocationError::Terminating);
    assert_connect_rolls_back(true, InvocationError::BrokenPipe);
    assert_server_replacement();
    assert_try_connect();
    assert_activation();
}
