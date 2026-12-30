use vespertine_abi::DeviceNodeId;
use vstd::StdResult;
use vstd::packet::ServiceClient;
use vstd::socket::Socket;
use vsystem::device::{
    DEVICE_MANAGER,
    DeviceOperation,
    DeviceSummary,
    OP_LIST,
    OP_OPERATE,
    OperateRequest,
    Operation,
};

pub struct DeviceManager(ServiceClient<Socket>);

impl DeviceManager {
    pub fn connect() -> StdResult<Self> { Ok(Self(ServiceClient::connect(DEVICE_MANAGER)?)) }

    pub fn list(&mut self) -> StdResult<Vec<DeviceSummary>> {
        let mut stream = self.0.call_stream(OP_LIST, None)?;
        let mut devices = Vec::new();
        while let Some(item) = stream.next_item()? {
            devices.push(DeviceSummary::decode(&item)?);
        }
        Ok(devices)
    }

    pub fn operate(&mut self, node: DeviceNodeId, operation: Operation, wait: bool) -> StdResult<DeviceOperation> {
        let request = OperateRequest { node, operation, wait }.encode()?;
        DeviceOperation::decode(&self.0.call(OP_OPERATE, Some(&request))?)
    }
}
