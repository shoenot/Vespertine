use vespertine_abi_derive::{
    Invoke,
    Wire,
};

use crate::op::*;
use crate::{
    Signal,
    SysError,
    View,
    WireField,
    wait_rights,
};

pub const INVOCATION_WIRE_LEN: usize = 64;
const _: () = assert!(size_of::<Invocation>() == INVOCATION_WIRE_LEN);

#[repr(C, u32)]
#[derive(Debug, Wire, Invoke)]
pub enum Invocation {
    // generic invocations
    #[rights_with(wait_rights)]
    Wait(Signal),
    /// usize::MAX offset uses and advances the cursor, for objects that have one
    #[rights(READ)]
    Read {
        offset: usize,
        buffer_ptr: usize,
        len: usize,
    },
    #[rights(WRITE)]
    Write {
        offset: usize,
        buffer_ptr: usize,
        len: usize,
    },
    /// sets the size of the object's contents
    #[rights(WRITE)]
    SetSize {
        size: usize,
    },
    /// ends the object's activity: processes, threads, task groups. Objects without a 'reason' ignore it
    #[rights(WRITE)]
    Terminate {
        reason: u32,
    },
    #[rights()]
    Describe {
        view: View,
        buffer_ptr: usize,
        len: usize,
    },
    /// moves up to 'max' items of 'item_len' bytes into the buffer. Returns num items moved
    #[rights(READ)]
    Take {
        buffer_ptr: usize,
        item_len: usize,
        max: usize,
        deadline_ns: u64,
    },
    #[rights(MUTATE)]
    SetEvent {
        set: Signal,
        clear: Signal,
    },

    // non generic invocations
    /// invocations that don't require a handle
    Local(LocalOp),
    Directory(DirectoryOp),
    File(FileOp),
    Vmo(VmoOp),
    Proc(ProcOp),
    Thread(ThreadOp),
    ProcessManager(ProcManOp),
    MemoryManager(MemManOp),
    MemPool(MemPoolOp),
    Socket(SocketOp),
    Portal(PortalOp),
    Notification(NotificationOp),
    Volume(VolumeOp),
    TaskGroup(TaskGroupOp),
    VolumeInventory(VolumeInventoryOp),
    Port(PortOp),
    DeviceInventory(DeviceInventoryOp),
    Device(DeviceOp),
    Log(LogOp),
    BlockQueue(BlockQueueOp),
}

pub fn decode_invocation(bytes: &[u8; INVOCATION_WIRE_LEN]) -> Result<Invocation, SysError> { Invocation::decode(bytes, 0) }
