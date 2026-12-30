use alloc::boxed::Box;
use alloc::collections::btree_map::BTreeMap;
use alloc::sync::{
    Arc,
    Weak,
};
use alloc::vec::Vec;
use core::pin::Pin;
use core::task::{
    Context,
    Poll,
    Waker,
};

use async_trait::async_trait;
use vespertine_abi::{
    AccessRights,
    CapabilityID,
    HandleID,
    Invocation,
    PortalOp,
    Signal,
};

use crate::executor::waiter::{
    AsyncWaiter,
    WaiterList,
    wake_all,
};
use crate::object::{HandleAuthority, InvocationResult};
use crate::object::help::RightsWrapper;
use crate::object::invoke::{
    InvocationError,
    InvokeContext,
};
use crate::object::ipc::socket::SocketEndpoint;
use crate::object::obj::{
    HandleEntry,
    KernelObject,
};
use crate::process::{
    Process,
    ProcessControlBlock,
    current_process,
};
use crate::sync::Mutex;

const MAX_SESSION_OFFERS: usize = 384;

#[derive(Debug, Clone)]
pub struct Server {
    /// weak so a published portal cannot keep a dead server's pcb alive
    owner: Weak<ProcessControlBlock>,
    accept_tx: Arc<SocketEndpoint>,
    capability: CapabilityID,
    max_rights: AccessRights,
}

impl Server {
    fn is_live(&self) -> bool {
        // TERMINATED is visible before the handle table is emptied, so the socket alone isn't enough
        self.owner.upgrade().is_some_and(|owner| !owner.is_terminating()) &&
            !self.accept_tx.current_signals().contains(Signal::PEER_CLOSED)
    }
}

#[derive(Debug)]
struct PortalState {
    server: Option<Server>,
    activatable: bool,
    waiting: usize,
    clients: WaiterList,
    demand: WaiterList,
}

impl PortalState {
    fn live_server(&self) -> Option<&Server> { self.server.as_ref().filter(|server| server.is_live()) }

    fn outcome(&self) -> Option<InvocationResult<Server>> {
        match self.live_server() {
            Some(server) => Some(Ok(server.clone())),
            None if self.activatable => None,
            None => Some(Err(InvocationError::BrokenPipe)),
        }
    }
}

#[derive(Debug)]
pub struct Portal {
    state: Mutex<PortalState>,
}

struct LiveServer<'a> {
    portal: &'a Portal,
    waiter: Arc<AsyncWaiter>,
    waiting: bool,
}

impl Future for LiveServer<'_> {
    type Output = InvocationResult<Server>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let this = self.get_mut();
        let mut state = this.portal.state.lock();
        if let Some(outcome) = state.outcome() {
            return Poll::Ready(outcome)
        }

        state.clients.register(&this.waiter, cx.waker());
        if !this.waiting {
            this.waiting = true;
            state.waiting += 1;
            let wakers = state.demand.take_wakers();
            drop(state);
            wake_all(wakers);
        }
        Poll::Pending
    }
}

impl Drop for LiveServer<'_> {
    fn drop(&mut self) {
        self.waiter.deactivate();
        if self.waiting {
            self.portal.state.lock().waiting -= 1;
        }
    }
}

impl Portal {
    pub fn unserved() -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(PortalState {
                server: None,
                activatable: false,
                waiting: 0,
                clients: WaiterList::new(),
                demand: WaiterList::new(),
            }),
        })
    }

    fn live_server(&self) -> LiveServer<'_> { LiveServer { portal: self, waiter: AsyncWaiter::new(), waiting: false } }

    fn set_activatable(&self, activatable: bool) {
        let mut state = self.state.lock();
        state.activatable = activatable;
        let wakers = if activatable { Vec::new() } else { state.clients.take_wakers() };
        drop(state);
        wake_all(wakers);
    }

    pub fn create(owner: &Process, capability: CapabilityID, max_rights: AccessRights) -> InvocationResult<(Arc<Self>, Arc<SocketEndpoint>)> {
        let portal = Self::unserved();
        let accept = portal.serve(owner, capability, max_rights)?;
        Ok((portal, accept))
    }

    pub fn serve(&self, owner: &Process, capability: CapabilityID, max_rights: AccessRights) -> InvocationResult<Arc<SocketEndpoint>> {
        let (accept_rx, accept_tx) = SocketEndpoint::new_pair(Some(owner.default_pool.state()))?;
        let mut state = self.state.lock();
        if state.live_server().is_some() {
            return Err(InvocationError::ResourceBusy);
        }
        let old = state.server.replace(Server { owner: Arc::downgrade(owner), accept_tx, capability, max_rights });
        let wakers = state.clients.take_wakers();
        drop(state);
        drop(old);
        wake_all(wakers);
        Ok(accept_rx)
    }

    async fn connect(&self, server: Server, capability: CapabilityID, requested_rights: AccessRights, authority: HandleAuthority, ctx: InvokeContext<'_>) -> InvocationResult<usize> {
        if capability != server.capability {
            return Err(InvocationError::InvalidArgument);
        }
        let granted_rights = requested_rights & server.max_rights;
        if granted_rights.is_empty() {
            return Err(InvocationError::AccessDenied);
        }
        let owner = server.owner.upgrade().ok_or(InvocationError::BrokenPipe)?;
        let caller = current_process().ok_or(InvocationError::InvalidHandle)?;
        let (client_endpoint, server_endpoint) = SocketEndpoint::new_pair(Some(caller.default_pool.state()))?;
        let (client_session, server_session) = PortalSession::new_pair(client_endpoint, server_endpoint, caller.clone(), owner.clone());

        let (server_handle, caller_process_handle) = {
            let mut handles = owner.handles.write();
            if handles.sealed() {
                return Err(InvocationError::BrokenPipe);
            }
            let server = handles.insert_with_authority(server_session, HandleAuthority::local(AccessRights::READ | AccessRights::WRITE));
            let process = handles.insert_with_authority(caller.clone(), HandleAuthority::local(AccessRights::READ));

            (server, process)
        };
        let client_handle = caller.handles.write().insert_with_authority(client_session, authority.derived_object(granted_rights));

        if let Err(error) = write_accept_message(&server.accept_tx, server_handle, caller_process_handle, ctx).await {
            let client = caller.handles.write().remove(client_handle);
            let (server, caller_process) = {
                let mut handles = owner.handles.write();
                (handles.remove(server_handle), handles.remove(caller_process_handle))
            };
            drop((client, server, caller_process));
            return Err(error);
        }
        Ok(client_handle.0)
    }
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
enum PortalSessionRole {
    Client,
    Server,
}

#[derive(Debug)]
struct OfferTable {
    next_id: usize,
    entries: BTreeMap<usize, HandleEntry>,
}

impl OfferTable {
    fn new() -> Self { Self { next_id: 1, entries: BTreeMap::new() } }
}

#[derive(Debug)]
struct PortalSessionShared {
    client: Process,
    server: Process,
    client_offers: Mutex<OfferTable>,
    server_offers: Mutex<OfferTable>,
}

#[derive(Debug)]
struct PortalSession {
    role: PortalSessionRole,
    endpoint: Arc<SocketEndpoint>,
    shared: Arc<PortalSessionShared>,
}

impl PortalSession {
    fn new_pair(ce: Arc<SocketEndpoint>, se: Arc<SocketEndpoint>, c: Process, s: Process) -> (Arc<Self>, Arc<Self>) {
        let shared = Arc::new(PortalSessionShared {
            client: c,
            server: s,
            client_offers: Mutex::new(OfferTable::new()),
            server_offers: Mutex::new(OfferTable::new()),
        });
        let client_session = Arc::new(Self { role: PortalSessionRole::Client, endpoint: ce, shared: shared.clone() });
        let server_session = Arc::new(Self { role: PortalSessionRole::Server, endpoint: se, shared });
        (client_session, server_session)
    }

    fn expected_process(&self) -> &Process {
        match self.role {
            PortalSessionRole::Client => &self.shared.client,
            PortalSessionRole::Server => &self.shared.server,
        }
    }

    fn current_process(&self) -> Result<Process, InvocationError> {
        let process = current_process().ok_or(InvocationError::InvalidHandle)?;

        if !Arc::ptr_eq(&process, self.expected_process()) {
            return Err(InvocationError::AccessDenied);
        }

        Ok(process.clone())
    }

    fn outgoing_offers(&self) -> &Mutex<OfferTable> {
        match self.role {
            PortalSessionRole::Client => &self.shared.client_offers,
            PortalSessionRole::Server => &self.shared.server_offers,
        }
    }

    fn incoming_offers(&self) -> &Mutex<OfferTable> {
        match self.role {
            PortalSessionRole::Client => &self.shared.server_offers,
            PortalSessionRole::Server => &self.shared.client_offers,
        }
    }

    fn offer(&self, handle: HandleID, max_rights: AccessRights, max_descendant_rights: AccessRights) -> Result<usize, InvocationError> {
        self.offer_mode(handle, max_rights, max_descendant_rights, false)
    }

    fn offer_mode(
        &self, handle: HandleID, max_rights: AccessRights, max_descendant_rights: AccessRights, inherit: bool,
    ) -> Result<usize, InvocationError> {
        if max_rights.is_empty() && max_descendant_rights.is_empty() {
            return Err(InvocationError::InvalidArgument);
        }

        let process = self.current_process()?;

        // resolve and pin the exact object now. closing or
        // reusing the original handle cannot change the offer.
        let offered = {
            let handles = process.handles.read();
            let entry = handles.resolve_entry(handle, max_rights)?;
            if inherit {
                entry.authority.descendant_rights.err_if_no(max_descendant_rights)?;
                if !entry.authority.delegation.inheritable() {
                    return Ok(0);
                }
                entry.inherited(max_rights, max_descendant_rights)?
            } else {
                entry.transferred(max_rights, max_descendant_rights)?
            }
        };

        let mut offers = self.outgoing_offers().lock();

        if offers.entries.len() >= MAX_SESSION_OFFERS {
            return Err(InvocationError::BufferFull);
        }

        let offer_id = offers.next_id;

        offers.next_id = offers.next_id.checked_add(1).ok_or(InvocationError::OutOfMemory)?;

        offers.entries.insert(offer_id, offered);

        Ok(offer_id)
    }

    fn accept(
        &self, offer_id: usize, requested_rights: AccessRights, requested_descendant_rights: AccessRights,
    ) -> Result<usize, InvocationError> {
        if requested_rights.is_empty() && requested_descendant_rights.is_empty() {
            return Err(InvocationError::InvalidArgument);
        }

        let process = self.current_process()?;

        let offered = {
            let mut offers = self.incoming_offers().lock();
            let offered = offers.entries.get(&offer_id).ok_or(InvocationError::InvalidArgument)?;

            let accepted = offered.attenuated(requested_rights, requested_descendant_rights)?;
            offers.entries.remove(&offer_id);
            accepted
        };

        let handle = process.handles.write().insert_entry(offered);

        Ok(handle.0)
    }

    fn revoke(&self, offer_id: usize) -> Result<usize, InvocationError> {
        self.current_process()?;
        self.outgoing_offers().lock().entries.remove(&offer_id).ok_or(InvocationError::InvalidArgument)?;
        Ok(0)
    }
}

#[async_trait]
impl KernelObject for Portal {
    fn type_name(&self) -> &'static str { "Portal" }

    async fn invoke(&self, invocation: Invocation, authority: HandleAuthority, ctx: InvokeContext<'_>) -> InvocationResult<usize> {
        match invocation {
            Invocation::Portal(PortalOp::Connect { capability, requested_rights }) => {
                let server = ctx.wait(self.live_server()).await?;
                self.connect(server, capability, requested_rights, authority, ctx).await
            },
            Invocation::Portal(PortalOp::TryConnect { capability, requested_rights }) => {
                let outcome = self.state.lock().outcome();
                let server = outcome.unwrap_or(Err(InvocationError::WouldBlock))?;
                self.connect(server, capability, requested_rights, authority, ctx).await
            },
            Invocation::Portal(PortalOp::Serve { capability, max_rights }) => {
                let process = current_process().ok_or(InvocationError::InvalidHandle)?;
                let accept = self.serve(process, capability, max_rights)?;
                Ok(process.handles.write().insert_with_authority(accept, HandleAuthority::local(AccessRights::READ)).0)
            },
            Invocation::Portal(PortalOp::SetActivatable { activatable }) => {
                self.set_activatable(activatable);
                Ok(0)
            },
            _ => Err(InvocationError::UnsupportedOperation),
        }
    }

    fn current_signals(&self) -> Signal {
        let state = self.state.lock();
        let demand = if state.waiting != 0 && state.live_server().is_none() { Signal::READABLE } else { Signal(0) };
        let connectable = if state.outcome().is_some() { Signal::CONNECTABLE } else { Signal(0) };
        demand | connectable
    }

    fn register_waiter(&self, requested: Signal, waiter: &Arc<AsyncWaiter>, waker: &Waker) -> InvocationResult<()> {
        let mut state = self.state.lock();
        match requested {
            Signal::READABLE => state.demand.register(waiter, waker),
            Signal::CONNECTABLE => state.clients.register(waiter, waker),
            _ => return Err(InvocationError::UnsupportedOperation),
        }
        Ok(())
    }
}

async fn write_accept_message(socket: &SocketEndpoint, session: HandleID, caller_process: HandleID, ctx: InvokeContext<'_>) -> InvocationResult<()> {
    let mut bytes = [0u8; 8];

    bytes[0..4].copy_from_slice(&(session.0 as u32).to_le_bytes());
    bytes[4..8].copy_from_slice(&(caller_process.0 as u32).to_le_bytes());

    socket.write_record(&bytes, ctx).await.map_err(|error| match error {
        InvocationError::UnsupportedOperation => InvocationError::BrokenPipe,
        error => error,
    })
}

#[async_trait]
impl KernelObject for PortalSession {
    fn type_name(&self) -> &'static str { "PortalSession" }

    async fn invoke(&self, invocation: Invocation, authority: HandleAuthority, ctx: InvokeContext<'_>) -> Result<usize, InvocationError> {
        match invocation {
            Invocation::Portal(PortalOp::OfferInherited { handle, max_rights, max_descendant_rights }) => {
                self.offer_mode(handle, max_rights, max_descendant_rights, true)
            },
            Invocation::Portal(PortalOp::Offer { handle, max_rights }) => self.offer(handle, max_rights, AccessRights::new()),
            Invocation::Portal(PortalOp::Accept { offer_id, requested_rights }) => {
                self.accept(offer_id, requested_rights, AccessRights::new())
            },
            Invocation::Portal(PortalOp::OfferWithDescendants { handle, max_rights, max_descendant_rights }) => {
                self.offer(handle, max_rights, max_descendant_rights)
            },
            Invocation::Portal(PortalOp::AcceptWithDescendants { offer_id, requested_rights, requested_descendant_rights }) => {
                self.accept(offer_id, requested_rights, requested_descendant_rights)
            },
            Invocation::Portal(PortalOp::Revoke { offer_id }) => self.revoke(offer_id),
            Invocation::Portal(PortalOp::Connect { .. }) => Err(InvocationError::UnsupportedOperation),
            other => self.endpoint.invoke(other, authority, ctx).await,
        }
    }

    fn current_signals(&self) -> Signal { self.endpoint.current_signals() }

    fn register_waiter(&self, requested: Signal, waiter: &Arc<AsyncWaiter>, waker: &Waker) -> Result<(), InvocationError> {
        KernelObject::register_waiter(self.endpoint.as_ref(), requested, waiter, waker)
    }
}

#[cfg(feature = "diagnostics")]
mod tests;

#[cfg(feature = "diagnostics")]
pub(crate) fn run_diagnostic_tests() { tests::run(); }
