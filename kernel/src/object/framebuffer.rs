use crate::object::HandleAuthority;
use alloc::boxed::Box;
use alloc::sync::Arc;
use core::cmp;

use async_trait::async_trait;
use vespertine_abi::{
    AccessRights,
    FileOp,
    Invocation,
};

use crate::drivers::video::FramebufferInfo;
use crate::object::help::RightsWrapper;
use crate::object::invoke::{
    InvocationError,
    InvokeContext,
};
use crate::object::obj::KernelObject;
use crate::object::vmo::VmoObject;
use crate::sync::IrqTicketLock;

#[derive(Debug)]
pub struct FramebufferDevice {
    pub vmo: Arc<VmoObject>,
    pub info: FramebufferInfo,
    pub offset: IrqTicketLock<usize>,
}

#[async_trait]
impl KernelObject for FramebufferDevice {
    fn type_name(&self) -> &'static str { "Framebuffer Device" }

    async fn invoke(&self, invocation: Invocation, authority: HandleAuthority, ctx: InvokeContext<'_>) -> Result<usize, InvocationError> {
        let calling_rights = authority.rights;
        match invocation {
            Invocation::File(FileOp::Read { offset, buffer_ptr, len }) => {
                calling_rights.err_if_no(AccessRights::READ)?;
                let mut current_offset = offset;
                let use_cursor = offset == usize::MAX;
                if use_cursor {
                    current_offset = *self.offset.lock();
                }

                let info_bytes = self.info.to_wire_bytes();

                if current_offset >= info_bytes.len() {
                    return Ok(0);
                }

                let bytes_available = info_bytes.len() - current_offset;
                let read_len = cmp::min(bytes_available, len);
                unsafe { ctx.write_buffer(buffer_ptr, &info_bytes[current_offset..current_offset + read_len])? };

                if use_cursor {
                    *self.offset.lock() += read_len;
                }

                Ok(read_len)
            },
            Invocation::File(FileOp::Seek { offset, whence }) => {
                let info_size = size_of::<FramebufferInfo>() as i64;
                let mut cursor = self.offset.lock();
                let new_pos = match whence {
                    0 => offset,
                    1 => (*cursor as i64) + offset,
                    2 => info_size + offset,
                    _ => return Err(InvocationError::UnsupportedOperation),
                };

                if new_pos < 0 {
                    return Err(InvocationError::UnsupportedOperation);
                }

                *cursor = new_pos as usize;
                Ok(*cursor)
            },
            // forward vmo ops straight to the framebuffer vmo
            Invocation::Vmo(op) => self.vmo.invoke(Invocation::Vmo(op), authority, ctx).await,
            _ => Err(InvocationError::UnsupportedOperation),
        }
    }
}
