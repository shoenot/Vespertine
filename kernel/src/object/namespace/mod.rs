pub(crate) mod resolver;

use alloc::string::String;
use alloc::vec;

use crate::object::invoke::{
    InvocationError,
    InvokeContext,
};

const PATH_MAX: usize = 4096;

pub fn copy_path(path_ptr: usize, path_len: usize, ctx: InvokeContext<'_>) -> Result<String, InvocationError> {
    if path_len > PATH_MAX {
        return Err(InvocationError::NameTooLong);
    }

    if path_len == 0 {
        return Ok(String::new());
    }

    let mut bytes = vec![0u8; path_len];

    unsafe { ctx.read_buffer(path_ptr, &mut bytes)? };

    String::from_utf8(bytes).map_err(|_| InvocationError::InvalidEncoding)
}
