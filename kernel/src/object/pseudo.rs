use crate::object::reply;
use vespertine_abi::View;
use crate::object::HandleAuthority;
use async_trait::async_trait;
use alloc::boxed::Box;
use vespertine_abi::{FileOp, FileStat, Invocation, ObjectType, STAT_DEVICE_KERNEL};
use vespertine_common::slab::PAGE_SIZE_4K;

use crate::{object::{InvocationResult, KernelObject, fs::file::device_stat, invoke::{InvocationError, InvokeContext, output::encode_file_stat}}, random};

#[derive(Debug, Clone, Copy)]
pub struct Random;

#[async_trait]
impl KernelObject for Random {
    fn type_name(&self) -> &'static str { "Random" }

    async fn invoke(&self, invocation: Invocation, authority: HandleAuthority, ctx: InvokeContext<'_>) -> InvocationResult<usize> {
        let calling_rights = authority.rights;
        match invocation {
            Invocation::Read { buffer_ptr, len, .. } => {
                if !random::is_ready() {
                    ctx.wait(async {
                        random::wait_ready().await;
                        Ok(())
                    })
                    .await?;
                }
                let len = len.min(random::MAX_REQUEST);
                random::fill_user(ctx, buffer_ptr, len)?;
                Ok(len)
            },
            Invocation::Write { buffer_ptr, len, .. } => {
                let len = len.min(random::MAX_REQUEST);

                let mut chunk = [0u8; 256];
                let mut done = 0;
                while done < len {
                    let n = (len - done).min(chunk.len());
                    let read = unsafe { ctx.read_buffer(buffer_ptr + done, &mut chunk[..n]) };
                    if read.is_ok() {
                        random::mix(&chunk[..n]);
                    }
                    vrand::secure_zero(&mut chunk);
                    read?;
                    done += n;
                }
                Ok(len)
            },
            Invocation::File(FileOp::Seek { .. }) | Invocation::File(FileOp::Sync) => Ok(0),
            Invocation::Describe { view: View::Stat, buffer_ptr, len } => {
                let stat = device_stat(calling_rights);
                unsafe { reply(ctx, buffer_ptr, len, &encode_file_stat(&stat)) }
            },
            _ => Err(InvocationError::UnsupportedOperation),
        }
    }
}


#[derive(Debug, Clone, Copy)]
pub struct Null;

#[async_trait]
impl KernelObject for Null {
    fn type_name(&self) -> &'static str { "Null" }

    async fn invoke(&self, invocation: Invocation, authority: HandleAuthority, ctx: InvokeContext<'_>) -> InvocationResult<usize> {
        let calling_rights = authority.rights;
        match invocation {
            Invocation::Read { .. } => {
                Ok(0)
            },
            Invocation::Write { len, .. } => {
                Ok(len)
            },
            Invocation::SetSize { .. } | Invocation::File(FileOp::SetAppend { .. }) => {
                Ok(0)
            },
            Invocation::File(FileOp::Seek { .. }) | Invocation::File(FileOp::Sync) => Ok(0),
            Invocation::Describe { view: View::Stat, buffer_ptr, len } => {
                let stat = device_stat(calling_rights);
                unsafe { reply(ctx, buffer_ptr, len, &encode_file_stat(&stat)) }
            },
            _ => Err(InvocationError::UnsupportedOperation),
        }
    }
}
