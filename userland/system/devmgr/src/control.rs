use std::rc::Rc;

use vasync::Handle;
use vasync::socket::AsyncSocket;
use vespertine_abi::packet::{
    KIND_ITEM,
    KIND_TYPE_DESCRIPTION,
};
use vstd::log::SystemLog;
use vstd::packet::record::encode_description;
use vstd::packet::{
    PacketRef,
    Request,
    ServicePacketReader,
    decode_request,
    encode_item,
};
use vstd::{
    StdResult,
    provider,
};
use vsystem::device::{
    DEVICE_MANAGER,
    DEVICE_OPERATION,
    DEVICE_SUMMARY,
    OP_LIST,
    OP_OPERATE,
    OperateRequest,
};
use vsystem::rpc::{
    self,
    Failure,
};
use vsystem::service::{
    INTERNAL_ERROR,
    INVALID_REQUEST,
};

use crate::manager::Manager;

struct Session {
    socket: AsyncSocket,
    manager: Rc<Manager>,
}

pub fn serve(handle: &Handle, manager: Rc<Manager>, log: Rc<SystemLog>) -> StdResult<()> {
    let accept = provider::serve(DEVICE_MANAGER.capability, DEVICE_MANAGER.rights)?;
    rpc::serve(handle, accept, "device control", log, move |socket| Session { socket, manager: manager.clone() }.run());
    Ok(())
}

impl Session {
    async fn run(self) -> StdResult<()> {
        for record in [DEVICE_SUMMARY, DEVICE_OPERATION] {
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

    async fn answer(&self, request: Request<'_>) -> StdResult<Result<Vec<u8>, Failure>> {
        Ok(match request.operation {
            OP_LIST => {
                for device in self.manager.list()? {
                    let item = encode_item(request.id, &device.encode()?)?;
                    self.socket.write_packet(PacketRef::new(KIND_ITEM, &item)).await?;
                }
                Ok(Vec::new())
            },
            OP_OPERATE => self.operate(request.arguments).await,
            other => Err(Failure { code: INVALID_REQUEST, message: format!("unknown request {other:#x}") }),
        })
    }

    async fn operate(&self, arguments: &[u8]) -> Result<Vec<u8>, Failure> {
        let request = OperateRequest::decode(arguments).map_err(|error| Failure::new(INVALID_REQUEST, error))?;
        let result = self.manager.operate(&request).await?;
        result.encode().map_err(|error| Failure::new(INTERNAL_ERROR, error))
    }
}
