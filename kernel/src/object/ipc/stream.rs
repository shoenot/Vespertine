use alloc::vec::Vec;

use vespertine_abi::AccessRights;
use vespertine_abi::packet::KIND_REPLY;
use vpacket::packet::{
    PacketFragments,
    PacketRef,
    Reply,
    ReplyBody,
    encode_reply,
};

use crate::object::invoke::InvocationError;
use crate::object::obj::KernelObject;
use crate::object::vfs::write_all_to_object;

pub(crate) async fn write_list_frame(sink: &dyn KernelObject, kind: u16, payload: &[u8]) -> Result<(), InvocationError> {
    let mut buffer = Vec::new();
    for fragment in PacketFragments::new(PacketRef::new(kind, payload)) {
        buffer.clear();
        buffer.extend_from_slice(&fragment.header);
        if let Some(prefix) = fragment.prefix {
            buffer.extend_from_slice(&prefix);
        }
        buffer.extend_from_slice(fragment.payload);
        write_all_to_object(sink, AccessRights::WRITE, &buffer).await?;
    }
    Ok(())
}

pub(crate) async fn write_list_reply(sink: &dyn KernelObject, id: u32, body: ReplyBody<'_>) -> Result<(), InvocationError> {
    let payload = encode_reply(Reply { id, body }).map_err(|_| InvocationError::InvalidArgument)?;
    write_list_frame(sink, KIND_REPLY, &payload).await
}
