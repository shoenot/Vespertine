use vespertine_abi::packet::TYPE_FIRST_RECORD;
use vespertine_abi::tag::CAP_DEVICE_CONTROL;
use vespertine_abi::{
    AccessRights,
    DeviceNodeId,
};
use vstd::packet::record::{
    ENUM,
    Field,
    NUMBER,
    TEXT,
    encode_record,
};
use vstd::packet::{
    CallResult,
    RecordDescriptor,
    ServiceDescriptor,
    packet_enum,
};
use vstd::{
    Error,
    StdResult,
};

use crate::service::Outcome;

pub const DEVICE_MANAGER: ServiceDescriptor = ServiceDescriptor {
    path: "/Services/DeviceManager",
    capability: CAP_DEVICE_CONTROL,
    rights: AccessRights::READ.union(AccessRights::WRITE),
};

packet_enum! {
    pub enum DeviceState: "vespertine.device.State" {
        NoDriver = "no-driver",
        InUse = "in-use",
        Unloaded = "unloaded",
        Starting = "starting",
        Running = "running",
        Stopping = "stopping",
        Restarting = "restarting",
        Failed = "failed",
    }
}

packet_enum! {
    pub enum Operation: "vespertine.device.Operation" {
        Load = "load",
        Unload = "unload",
    }
}

pub const DEVICE_SUMMARY: RecordDescriptor = RecordDescriptor {
    id: TYPE_FIRST_RECORD,
    name: "vespertine.device.Summary",
    version: 1,
    fields: &[
        ("node", NUMBER),
        ("bus", TEXT),
        ("address", TEXT),
        ("type", TEXT),
        ("class", NUMBER),
        ("vendor", NUMBER),
        ("product", NUMBER),
        ("driver", TEXT),
        ("pid", TEXT),
        ("state", ENUM),
        ("entry", TEXT),
        ("detail", TEXT),
    ],
};

pub const DEVICE_OPERATION: RecordDescriptor = RecordDescriptor {
    id: TYPE_FIRST_RECORD + 1,
    name: "vespertine.device.OperationResult",
    version: 1,
    fields: &[("address", TEXT), ("entry", TEXT), ("operation", ENUM), ("outcome", ENUM), ("current", ENUM), ("detail", TEXT)],
};

pub const OPERATE_REQUEST: RecordDescriptor = RecordDescriptor {
    id: TYPE_FIRST_RECORD,
    name: "vespertine.device.OperateRequest",
    version: 1,
    fields: &[("node", NUMBER), ("operation", ENUM), ("wait", NUMBER)],
};

pub const OP_LIST: u32 = 0x4D00;
pub const OP_OPERATE: u32 = 0x4D01;

fn invalid(message: &str) -> Error { Error::invalid_encoding(message.into()) }

#[derive(Debug, Clone)]
pub struct DeviceSummary {
    pub node: DeviceNodeId,
    pub bus: String,
    pub address: String,
    pub kind: String,
    /// class, subclass and programming interface, one byte each
    pub class: u32,
    pub vendor: u16,
    pub product: u16,
    pub driver: String,
    pub pid: String,
    pub state: DeviceState,
    /// below /Devices, reserved even while the driver isn't running
    pub entry: String,
    pub detail: String,
}

impl DeviceSummary {
    pub fn fields(&self) -> [Field<'_>; 12] {
        [
            Field::Number(self.node.0),
            Field::Text(&self.bus),
            Field::Text(&self.address),
            Field::Text(&self.kind),
            Field::Number(self.class.into()),
            Field::Number(self.vendor.into()),
            Field::Number(self.product.into()),
            Field::Text(&self.driver),
            Field::Text(&self.pid),
            self.state.field(),
            Field::Text(&self.entry),
            Field::Text(&self.detail),
        ]
    }

    pub fn encode(&self) -> StdResult<Vec<u8>> { Ok(encode_record(DEVICE_SUMMARY, &self.fields())?) }

    pub fn decode(value: &CallResult) -> StdResult<Self> {
        let fields = DEVICE_SUMMARY.decode_result(value)?;
        let [
            Field::Number(node),
            Field::Text(bus),
            Field::Text(address),
            Field::Text(kind),
            Field::Number(class),
            Field::Number(vendor),
            Field::Number(product),
            Field::Text(driver),
            Field::Text(pid),
            state,
            Field::Text(entry),
            Field::Text(detail),
        ] = fields.as_slice()
        else {
            return Err(invalid("invalid device summary"));
        };
        Ok(Self {
            node: DeviceNodeId(*node),
            bus: (*bus).into(),
            address: (*address).into(),
            kind: (*kind).into(),
            class: u32::try_from(*class).map_err(|_| invalid("invalid device class"))?,
            vendor: u16::try_from(*vendor).map_err(|_| invalid("invalid vendor id"))?,
            product: u16::try_from(*product).map_err(|_| invalid("invalid product id"))?,
            driver: (*driver).into(),
            pid: (*pid).into(),
            state: DeviceState::from_field(state)?,
            entry: (*entry).into(),
            detail: (*detail).into(),
        })
    }
}

#[derive(Debug, Clone)]
pub struct DeviceOperation {
    pub address: String,
    pub entry: String,
    pub operation: Operation,
    pub outcome: Outcome,
    pub current: DeviceState,
    pub detail: String,
}

impl DeviceOperation {
    pub fn fields(&self) -> [Field<'_>; 6] {
        [
            Field::Text(&self.address),
            Field::Text(&self.entry),
            self.operation.field(),
            self.outcome.field(),
            self.current.field(),
            Field::Text(&self.detail),
        ]
    }

    pub fn encode(&self) -> StdResult<Vec<u8>> { Ok(encode_record(DEVICE_OPERATION, &self.fields())?) }

    pub fn decode(value: &CallResult) -> StdResult<Self> {
        let fields = DEVICE_OPERATION.decode_result(value)?;
        let [Field::Text(address), Field::Text(entry), operation, outcome, current, Field::Text(detail)] = fields.as_slice() else {
            return Err(invalid("invalid device operation"));
        };
        Ok(Self {
            address: (*address).into(),
            entry: (*entry).into(),
            operation: Operation::from_field(operation)?,
            outcome: Outcome::from_field(outcome)?,
            current: DeviceState::from_field(current)?,
            detail: (*detail).into(),
        })
    }
}

#[derive(Debug, Clone)]
pub struct OperateRequest {
    pub node: DeviceNodeId,
    pub operation: Operation,
    pub wait: bool,
}

impl OperateRequest {
    pub fn encode(&self) -> StdResult<Vec<u8>> {
        let fields = [Field::Number(self.node.0), self.operation.field(), Field::Number(u64::from(self.wait))];
        Ok(encode_record(OPERATE_REQUEST, &fields)?)
    }

    pub fn decode(bytes: &[u8]) -> StdResult<Self> {
        let fields = OPERATE_REQUEST.decode_argument(bytes)?;
        let [Field::Number(node), operation, Field::Number(wait @ (0 | 1))] = fields.as_slice() else {
            return Err(invalid("invalid device operation request"));
        };
        Ok(Self { node: DeviceNodeId(*node), operation: Operation::from_field(operation)?, wait: *wait == 1 })
    }
}
