use std::num::NonZeroU32;
use std::rc::Rc;
use std::sync::Arc;

use vasync::socket::AsyncSocket;
use vasync::{
    AsyncRead,
    Handle,
};
use vespertine_abi::packet::{
    KIND_ITEM,
    KIND_REPLY,
    KIND_TYPE_DESCRIPTION,
};
use vespertine_abi::tag::CAP_SERVICE_CONTROL;
use vespertine_abi::{
    AccessRights as R,
    LogLevel,
};
use vstd::log::SystemLog;
use vstd::packet::record::encode_description;
use vstd::packet::types::string::decode_text;
use vstd::packet::{
    PacketRef,
    Reply,
    ReplyBody,
    Request,
    ServicePacketReader,
    decode_request,
    encode_item,
    encode_reply,
};
use vstd::portal::create_portal;
use vstd::prelude::*;
use vstd::socket::Socket;
use vsys::{
    sys_close,
    sys_duplicate,
};
use vsystem::service::{
    INTERNAL_ERROR,
    INVALID_REQUEST,
    MAX_SERVICE_NAME,
    NOT_FOUND,
    OP_LIST,
    OP_OPERATE,
    OP_STATUS,
    OperateRequest,
    Operation,
    REFUSED,
    SERVICE_OPERATION,
    SERVICE_SUMMARY,
};

use crate::handle::Owned;
use crate::service::Service;
use crate::write_both;

type Services = Rc<[Rc<Service>]>;

struct Failure {
    code: NonZeroU32,
    message: String,
}

impl Failure {
    fn invalid(error: Error) -> Self { Self { code: INVALID_REQUEST, message: error.to_string() } }

    fn internal(error: Error) -> Self { Self { code: INTERNAL_ERROR, message: error.to_string() } }
}

pub fn serve(handle: &Handle, services: Vec<Rc<Service>>, log: Arc<SystemLog>) -> Result<Owned, Error> {
    let (portal, accept) = create_portal(CAP_SERVICE_CONTROL, R::READ | R::WRITE)?;
    let connect_only = Owned::new(sys_duplicate(portal.handle(), R::READ, R::new())?);
    let accept = AsyncSocket::new(accept, handle);
    let sessions = handle.clone();

    handle.spawn(async move {
        if let Err(error) = accept_clients(&sessions, accept, services.into(), &log).await {
            write_both(&log, LogLevel::Error, &format!("service control stopped: {error:?}"));
        }
    });
    Ok(connect_only)
}

async fn accept_clients(handle: &Handle, accept: AsyncSocket, services: Services, log: &Arc<SystemLog>) -> Result<(), Error> {
    let mut message = [0; 8];
    while accept.read_exact_or_eof(&mut message).await? {
        let [s0, s1, s2, s3, p0, p1, p2, p3] = message;
        let _ = sys_close(HandleID(u32::from_le_bytes([p0, p1, p2, p3]) as usize));
        let socket = Socket::from_handle(HandleID(u32::from_le_bytes([s0, s1, s2, s3]) as usize));

        let session = Session { socket: AsyncSocket::new(socket, handle), services: services.clone() };
        let log = log.clone();
        handle.spawn(async move {
            if let Err(error) = session.run().await {
                write_both(&log, LogLevel::Warn, &format!("service control session ended: {error:?}"));
            }
        });
    }
    Ok(())
}

struct Session {
    socket: AsyncSocket,
    services: Services,
}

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
            let body = match &result {
                Ok(value) => ReplyBody::Success(value),
                Err(failure) => ReplyBody::Failure { code: failure.code, message: &failure.message },
            };
            let reply = encode_reply(Reply { id, body })?;
            self.socket.write_packet(PacketRef::new(KIND_REPLY, &reply)).await?;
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
            other => Err(Failure { code: INVALID_REQUEST, message: format!("unknown request {other:#x}") }),
        })
    }

    fn status(&self, arguments: &[u8]) -> Result<Vec<u8>, Failure> {
        let name = decode_text(arguments, MAX_SERVICE_NAME).map_err(|error| Failure::invalid(error.into()))?;
        self.find(&name)?.summary().and_then(|summary| summary.encode()).map_err(Failure::internal)
    }

    async fn operate(&self, arguments: &[u8]) -> Result<Vec<u8>, Failure> {
        let request = OperateRequest::decode(arguments).map_err(Failure::invalid)?;
        let service = self.find(&request.name)?;
        if service.provider.required && request.operation == Operation::Stop {
            return Err(Failure { code: REFUSED, message: format!("{} can be restarted but not stopped", request.name) });
        }
        service.operate(request.operation, request.wait).await.encode().map_err(Failure::internal)
    }

    fn find(&self, name: &str) -> Result<&Service, Failure> {
        self.services
            .iter()
            .find(|service| service.provider.name == name)
            .map(|service| &**service)
            .ok_or_else(|| Failure { code: NOT_FOUND, message: format!("no service named '{name}'") })
    }
}
