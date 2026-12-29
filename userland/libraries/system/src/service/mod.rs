use std::num::NonZeroU32;

use vespertine_abi::packet::TYPE_FIRST_RECORD;
use vstd::packet::record::{
    DATETIME,
    ENUM,
    Field,
    NUMBER,
    TEXT,
    encode_record,
};
use vstd::packet::types::datetime::DateTimeValue;
use vstd::packet::{
    CallResult,
    RecordDescriptor,
    packet_enum,
};
use vstd::Error;


packet_enum! {
    pub enum ServiceState: "vespertine.service.State" {
        Stopped = "stopped",
        Starting = "starting",
        Running = "running",
        Stopping = "stopping",
        Backoff = "backoff",
        Failed = "failed",
    }
}

packet_enum! {
    pub enum Operation: "vespertine.service.Operation" {
        Start = "start",
        Stop = "stop",
        Restart = "restart",
    }
}

packet_enum! {
    pub enum Enablement: "vespertine.service.Enablement" {
        Disabled = "disabled",
        Enabled = "enabled",
    }
}

packet_enum! {
    pub enum Outcome: "vespertine.service.Outcome" {
        Completed = "completed",
        Unchanged = "unchanged",
        Accepted = "accepted",
        Superseded = "superseded",
        Failed = "failed",
    }
}

pub const SERVICE_SUMMARY: RecordDescriptor = RecordDescriptor {
    id: TYPE_FIRST_RECORD,
    name: "vespertine.service.Summary",
    version: 2,
    fields: &[("name", TEXT), ("pid", TEXT), ("state", ENUM), ("since", DATETIME), ("enablement", ENUM)],
};

pub const SERVICE_OPERATION: RecordDescriptor = RecordDescriptor {
    id: TYPE_FIRST_RECORD + 1,
    name: "vespertine.service.OperationResult",
    version: 1,
    fields: &[("name", TEXT), ("operation", ENUM), ("outcome", ENUM), ("previous", ENUM), ("current", ENUM), ("detail", TEXT)],
};

pub const OPERATE_REQUEST: RecordDescriptor = RecordDescriptor {
    id: TYPE_FIRST_RECORD,
    name: "vespertine.service.OperateRequest",
    version: 1,
    fields: &[("name", TEXT), ("operation", ENUM), ("wait", NUMBER)],
};

pub const ENABLEMENT_REQUEST: RecordDescriptor = RecordDescriptor {
    id: TYPE_FIRST_RECORD,
    name: "vespertine.service.EnablementRequest",
    version: 1,
    fields: &[("name", TEXT), ("enablement", ENUM)],
};

pub const OP_LIST: u32 = 0x4C00;
pub const OP_STATUS: u32 = 0x4C01;
pub const OP_OPERATE: u32 = 0x4C02;
pub const OP_SET_ENABLEMENT: u32 = 0x4C03;

pub const NOT_FOUND: NonZeroU32 = NonZeroU32::new(1).unwrap();
pub const INVALID_REQUEST: NonZeroU32 = NonZeroU32::new(2).unwrap();
pub const REFUSED: NonZeroU32 = NonZeroU32::new(3).unwrap();
pub const INTERNAL_ERROR: NonZeroU32 = NonZeroU32::new(4).unwrap();

pub const MAX_SERVICE_NAME: usize = 64;

fn invalid(message: &str) -> Error { Error::invalid_encoding(message.into()).into() }

#[derive(Debug, Clone)]
pub struct ServiceSummary {
    pub name: String,
    pub pid: String,
    pub state: ServiceState,
    pub since: DateTimeValue,
    pub enablement: Enablement,
}

impl ServiceSummary {
    pub fn fields(&self) -> [Field<'_>; 5] {
        [Field::Text(&self.name), Field::Text(&self.pid), self.state.field(), Field::DateTime(self.since), self.enablement.field()]
    }

    pub fn encode(&self) -> Result<Vec<u8>, Error> { Ok(encode_record(SERVICE_SUMMARY, &self.fields())?) }

    pub fn decode(value: &CallResult) -> Result<Self, Error> {
        let fields = SERVICE_SUMMARY.decode_result(value)?;
        let [Field::Text(name), Field::Text(pid), state, Field::DateTime(since), enablement] = fields.as_slice() else {
            return Err(invalid("invalid service summary"));
        };
        Ok(Self {
            name: (*name).into(),
            pid: (*pid).into(),
            state: ServiceState::from_field(state)?,
            since: *since,
            enablement: Enablement::from_field(enablement)?,
        })
    }
}

#[derive(Debug, Clone)]
pub struct ServiceOperation {
    pub name: String,
    pub operation: Operation,
    pub outcome: Outcome,
    pub previous: ServiceState,
    pub current: ServiceState,
    pub detail: String,
}

impl ServiceOperation {
    pub fn fields(&self) -> [Field<'_>; 6] {
        [
            Field::Text(&self.name),
            self.operation.field(),
            self.outcome.field(),
            self.previous.field(),
            self.current.field(),
            Field::Text(&self.detail),
        ]
    }

    pub fn encode(&self) -> Result<Vec<u8>, Error> { Ok(encode_record(SERVICE_OPERATION, &self.fields())?) }

    pub fn decode(value: &CallResult) -> Result<Self, Error> {
        let fields = SERVICE_OPERATION.decode_result(value)?;
        let [Field::Text(name), operation, outcome, previous, current, Field::Text(detail)] = fields.as_slice() else {
            return Err(invalid("invalid service operation"));
        };
        Ok(Self {
            name: (*name).into(),
            operation: Operation::from_field(operation)?,
            outcome: Outcome::from_field(outcome)?,
            previous: ServiceState::from_field(previous)?,
            current: ServiceState::from_field(current)?,
            detail: (*detail).into(),
        })
    }
}

#[derive(Debug, Clone)]
pub struct OperateRequest {
    pub name: String,
    pub operation: Operation,
    pub wait: bool,
}

impl OperateRequest {
    pub fn encode(&self) -> Result<Vec<u8>, Error> {
        let fields = [Field::Text(&self.name), self.operation.field(), Field::Number(u64::from(self.wait))];
        Ok(encode_record(OPERATE_REQUEST, &fields)?)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
        let fields = OPERATE_REQUEST.decode_argument(bytes)?;
        let [Field::Text(name), operation, Field::Number(wait @ (0 | 1))] = fields.as_slice() else {
            return Err(invalid("invalid service operation request"));
        };
        Ok(Self { name: (*name).into(), operation: Operation::from_field(operation)?, wait: *wait == 1 })
    }
}

#[derive(Debug, Clone)]
pub struct EnablementRequest {
    pub name: String,
    pub enablement: Enablement,
}

impl EnablementRequest {
    pub fn encode(&self) -> Result<Vec<u8>, Error> {
        Ok(encode_record(ENABLEMENT_REQUEST, &[Field::Text(&self.name), self.enablement.field()])?)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
        let fields = ENABLEMENT_REQUEST.decode_argument(bytes)?;
        let [Field::Text(name), enablement] = fields.as_slice() else {
            return Err(invalid("invalid service enablement request"));
        };
        Ok(Self { name: (*name).into(), enablement: Enablement::from_field(enablement)? })
    }
}
