use alloc::boxed::Box;

use async_trait::async_trait;
use vespertine_abi::{
    AccessRights,
    FileOp,
    FileStat,
    Invocation,
    ObjectType,
    STAT_DEVICE_KERNEL,
};

use crate::memory::PAGE_SIZE_4K;
use crate::object::help::RightsWrapper;
use crate::object::invoke::output::encode_file_stat;
use crate::object::invoke::{
    InvocationError,
    InvokeContext,
};
use crate::object::{
    InvocationResult,
    KernelObject,
};

#[derive(Debug, Clone, Copy)]
pub struct Null;

#[async_trait]
impl KernelObject for Null {
    fn type_name(&self) -> &'static str { "Null" }

    async fn invoke(&self, invocation: Invocation, calling_rights: AccessRights, ctx: InvokeContext<'_>) -> InvocationResult<usize> {
        match invocation {
            Invocation::File(FileOp::Read { .. }) => {
                calling_rights.err_if_no(AccessRights::READ)?;
                Ok(0)
            },
            Invocation::File(FileOp::Write { len, .. }) => {
                calling_rights.err_if_no(AccessRights::WRITE)?;
                Ok(len)
            },
            Invocation::File(FileOp::Truncate { .. }) | Invocation::File(FileOp::SetAppend { .. }) => {
                calling_rights.err_if_no(AccessRights::WRITE)?;
                Ok(0)
            },
            Invocation::File(FileOp::Seek { .. }) | Invocation::File(FileOp::Sync) => Ok(0),
            Invocation::File(FileOp::Stat { stat_ptr }) => {
                let mut mode = 0;
                if calling_rights.contains(AccessRights::READ) {
                    mode |= 0o444
                };
                if calling_rights.contains(AccessRights::WRITE) {
                    mode |= 0o222
                };
                let stat = FileStat {
                    object_type: ObjectType::Device as u32,
                    mode,
                    user: 0,
                    _group: 0,
                    inode: 1,
                    device: STAT_DEVICE_KERNEL,
                    size: 0,
                    block_size: PAGE_SIZE_4K as u32,
                    blocks: 0,
                    nlink: 1,
                    atime_sec: 0,
                    atime_nsec: 0,
                    mtime_sec: 0,
                    mtime_nsec: 0,
                    ctime_sec: 0,
                    ctime_nsec: 0,
                };
                unsafe { ctx.write_buffer(stat_ptr, &encode_file_stat(&stat))? };
                Ok(0)
            },
            _ => Err(InvocationError::UnsupportedOperation),
        }
    }
}
