use std::rc::Rc;

use vasync::Handle;
use vasync::socket::AsyncSocket;
use vespertine_abi::AccessRights as R;
use vespertine_abi::packet::{
    KIND_ITEM,
    KIND_TYPE_DESCRIPTION,
};
use vespertine_abi::tag::CAP_SERVICE_CONTROL;
use vstd::log::SystemLog;
use vstd::packet::record::encode_description;
use vstd::packet::types::string::decode_text;
use vstd::packet::{
    PacketRef,
    Request,
    ServicePacketReader,
    decode_request,
    encode_item,
};
use vstd::{
    Error,
    StdResult,
    provider,
};
use vsystem::rpc::{
    self,
    Failure,
};
use vsystem::service::{
    Enablement,
    EnablementRequest,
    INTERNAL_ERROR,
    INVALID_REQUEST,
    MAX_SERVICE_NAME,
    NOT_FOUND,
    OP_LIST,
    OP_OPERATE,
    OP_SET_ENABLEMENT,
    OP_STATUS,
    OperateRequest,
    Operation,
    REFUSED,
    SERVICE_OPERATION,
    SERVICE_SUMMARY,
};

use crate::enablement;
use crate::service::Service;

type Services = Rc<[Rc<Service>]>;

struct Session {
    socket: AsyncSocket,
    services: Services,
}

pub fn serve(handle: &Handle, services: Vec<Rc<Service>>, log: Rc<SystemLog>) -> StdResult<()> {
    let accept = provider::serve(CAP_SERVICE_CONTROL, R::READ | R::WRITE)?;
    let services = Services::from(services);
    rpc::serve(handle, accept, "service control", log, move |socket| Session { socket, services: services.clone() }.run());
    Ok(())
}

fn invalid(error: Error) -> Failure { Failure::new(INVALID_REQUEST, error) }

fn internal(error: Error) -> Failure { Failure::new(INTERNAL_ERROR, error) }

impl Session {
    async fn run(self) -> Result<(), Error> {
        for record in [SERVICE_SUMMARY, SERVICE_OPERATION] {
            let description = encode_description(record.id, record.name, record.version, record.fields)?;
            self.socket.write_packet(PacketRef::new(KIND_TYPE_DESCRIPTION, &description)).await?;
        }

        let mut reader = ServicePacketReader::service();
        while let Some(packet) = self.socket.read_packet(&mut reader).await? {
            let request = decode_request(packet.as_ref())?;
            let id = request.id;
            let result = self.answer(request).await?;
            rpc::reply(&self.socket, id, &result).await?;
        }
        Ok(())
    }

    async fn answer(&self, request: Request<'_>) -> Result<Result<Vec<u8>, Failure>, Error> {
        Ok(match request.operation {
            OP_LIST => {
                for service in self.services.iter() {
                    let item = encode_item(request.id, &service.summary()?.encode()?)?;
                    self.socket.write_packet(PacketRef::new(KIND_ITEM, &item)).await?;
                }
                Ok(Vec::new())
            },
            OP_STATUS => self.status(request.arguments),
            OP_OPERATE => self.operate(request.arguments).await,
            OP_SET_ENABLEMENT => self.set_enablement(request.arguments),
            other => Err(Failure { code: INVALID_REQUEST, message: format!("unknown request {other:#x}") }),
        })
    }

    fn status(&self, arguments: &[u8]) -> Result<Vec<u8>, Failure> {
        let name = decode_text(arguments, MAX_SERVICE_NAME).map_err(|error| invalid(error.into()))?;
        self.find(&name)?.summary().and_then(|summary| summary.encode()).map_err(internal)
    }

    async fn operate(&self, arguments: &[u8]) -> Result<Vec<u8>, Failure> {
        let request = OperateRequest::decode(arguments).map_err(invalid)?;
        let service = self.find(&request.name)?;
        if service.definition.required && request.operation == Operation::Stop {
            return Err(Failure { code: REFUSED, message: format!("{} can be restarted but not stopped", request.name) });
        }
        service.operate(request.operation, request.wait).await.encode().map_err(internal)
    }

    fn set_enablement(&self, arguments: &[u8]) -> Result<Vec<u8>, Failure> {
        let request = EnablementRequest::decode(arguments).map_err(invalid)?;
        let service = self.find(&request.name)?;
        if service.definition.required && request.enablement == Enablement::Disabled {
            return Err(Failure { code: REFUSED, message: format!("{} is required and cannot be disabled", request.name) });
        }
        enablement::set(&request.name, request.enablement == Enablement::Enabled).map_err(internal)?;
        service.set_enablement(request.enablement);
        service.summary().and_then(|summary| summary.encode()).map_err(internal)
    }

    fn find(&self, name: &str) -> Result<&Service, Failure> {
        self.services
            .iter()
            .find(|service| service.definition.name == name)
            .map(|service| &**service)
            .ok_or_else(|| Failure { code: NOT_FOUND, message: format!("no service named '{name}'") })
    }
}
