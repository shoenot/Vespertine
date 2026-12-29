use vespertine_abi::{AccessRights, tag::CAP_SERVICE_CONTROL};
use vstd::{Error, StdResult, env, packet::{ServiceClient, types::string::encode_text}, portal, socket::Socket};
use vsystem::service::{EnablementRequest, MAX_SERVICE_NAME, OP_LIST, OP_OPERATE, OP_SET_ENABLEMENT, OP_STATUS, OperateRequest, ServiceOperation, ServiceSummary};


pub struct ServiceManager(ServiceClient<Socket>);

impl ServiceManager {
    pub fn connect() -> StdResult<Self> {
        let grant = env::capability(CAP_SERVICE_CONTROL)
            .ok_or_else(|| Error::access_denied("no service control capability".into()))?;
        let session = portal::connect(grant.id, CAP_SERVICE_CONTROL, AccessRights::READ | AccessRights::WRITE)?;
        Ok(Self(ServiceClient::from_transport(Socket::from_handle(session.into_id()))))
    }

    pub fn list(&mut self) -> StdResult<Vec<ServiceSummary>> {
        let mut stream = self.0.call_stream(OP_LIST, None)?;
        let mut services = Vec::new();
        while let Some(item) = stream.next_item()? {
            services.push(ServiceSummary::decode(&item)?);
        }
        Ok(services)
    }

    pub fn status(&mut self, name: &str) -> StdResult<ServiceSummary> {
        let name = encode_text(name, MAX_SERVICE_NAME)?;
        ServiceSummary::decode(&self.0.call(OP_STATUS, Some(&name))?)
    }

    pub fn set_enablement(&mut self, request: &EnablementRequest) -> StdResult<ServiceSummary> {
        ServiceSummary::decode(&self.0.call(OP_SET_ENABLEMENT, Some(&request.encode()?))?)
    }

    pub fn operate(&mut self, request: &OperateRequest) -> StdResult<ServiceOperation> {
        ServiceOperation::decode(&self.0.call(OP_OPERATE, Some(&request.encode()?))?)
    }
}
