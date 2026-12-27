use alloc::string::String;
use alloc::vec::Vec;

use vespertine_abi::app::launcher::*;
use vespertine_abi::tag::CAP_LAUNCHER_CONNECT;
use vespertine_abi::{
    AccessRights,
    HandleID,
};
use vpacket::launcher::*;
use vpacket::packet::{
    CallError,
    ServiceClient,
};

use crate::portal::{
    self,
    PortalOfferId,
    accept_handle,
    offer_handle,
    offer_handle_with_descendants,
    revoke_offer,
};
use crate::process::{
    Process,
    SuspendedProcess,
};
use crate::{
    Error,
    Handle,
    Socket,
};

pub struct Launcher {
    session: ServiceClient<Socket>,
}
impl Launcher {
    pub fn connect(portal: HandleID) -> Result<Self, Error> {
        let handle = portal::connect(portal, CAP_LAUNCHER_CONNECT, AccessRights::READ | AccessRights::WRITE)?;
        Ok(Self { session: ServiceClient::from_transport(Socket::from_handle(handle.into_id())) })
    }

    fn session_handle(&self) -> Result<HandleID, Error> { self.session.transport().map(Socket::handle).ok_or(Error::Disconnected) }

    pub fn execute(&mut self, request: ExecuteRequest) -> Result<ExecuteResponse, Error> {
        let argument = request.encode()?;
        match self.session.call(LAUNCHER_EXECUTE_REQUEST, Some(&argument)) {
            Ok(result) => {
                Ok(ExecuteResponse { status: LAUNCHER_STATUS_OK, process_offer: Some(positive(result.as_u64()?)?), message: String::new() })
            },
            Err(CallError::Remote { code, message }) => Ok(ExecuteResponse { status: code.get(), process_offer: None, message }),
            Err(CallError::Io(error)) => Err(error),
            Err(CallError::Protocol(error)) => Err(error.into()),
            Err(CallError::Closed) => Err(Error::Disconnected),
        }
    }

    pub fn offer(&self, handle: HandleID, max_rights: AccessRights) -> Result<PortalOfferId, Error> {
        offer_handle(self.session_handle()?, handle, max_rights)
    }

    pub fn accept(&self, offer_id: PortalOfferId, requested_rights: AccessRights) -> Result<Handle, Error> {
        accept_handle(self.session_handle()?, offer_id, requested_rights)
    }

    pub fn revoke(&self, offer_id: PortalOfferId) -> Result<(), Error> { revoke_offer(self.session_handle()?, offer_id) }

    pub fn accept_process(&self, offer: PortalOfferId) -> Result<SuspendedProcess, Error> {
        let handle = self.accept(offer, AccessRights::READ | AccessRights::WRITE)?;
        Ok(SuspendedProcess::new(Process::from_handle(handle.into_id())))
    }
}

pub struct PendingOffers<'a> {
    launcher: &'a mut Launcher,
    pending: Vec<PortalOfferId>,
}

impl Drop for PendingOffers<'_> {
    fn drop(&mut self) {
        // dawn consumes accepted offers, anything else is revoked
        for &id in &self.pending {
            let _ = self.launcher.revoke(id);
        }
    }
}

impl<'a> PendingOffers<'a> {
    pub fn new(launcher: &'a mut Launcher) -> Self { Self { launcher, pending: Vec::new() } }

    pub fn offer(&mut self, handle: HandleID, rights: AccessRights) -> Result<PortalOfferId, Error> {
        let id = self.launcher.offer(handle, rights)?;
        self.pending.push(id);
        Ok(id)
    }

    pub fn inherit(&mut self, handle: HandleID, rights: AccessRights) -> Result<Option<PortalOfferId>, Error> {
        let session = self.launcher.session_handle()?;
        let offer = portal::offer_inherited(session, handle, rights)?;
        if let Some(id) = offer {
            self.pending.push(id);
        }
        Ok(offer)
    }

    pub fn place(&mut self, handle: HandleID, rights: AccessRights, below: AccessRights) -> Result<PlaceOffer, Error> {
        let session = self.launcher.session_handle()?;
        let offer = offer_handle_with_descendants(session, handle, rights, below)?;
        self.pending.push(offer);
        Ok(PlaceOffer { offer, rights, below })
    }

    pub fn execute(self, request: ExecuteRequest) -> Result<ExecuteResponse, Error> { self.launcher.execute(request) }
}
