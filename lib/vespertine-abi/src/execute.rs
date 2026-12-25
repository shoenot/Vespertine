use crate::{
    AccessRights,
    GrantMode,
    HandleID,
    ProcSignalSet,
    SpawnCredentials,
    SysError,
    Wire,
    WireField,
};

pub const PROC_NAME_LEN_MAX: usize = 128;
pub const THREAD_NAME_LEN_MAX: usize = 128;
pub const SPAWN_ARGS_MAX: usize = 2 * 1024 * 1024;
pub const SPAWN_GRANTS_MAX: usize = 1024;
pub const EXEC_PATH_MAX: usize = 4096;
pub const NAMESPACE_BINDINGS_MAX_BYTES: usize = 16 * 1024;
pub const NAMESPACE_BINDING_HEADER_LEN: usize = 12;
pub const NAMESPACE_BINDING_OBJECT: u8 = 0;
pub const NAMESPACE_BINDING_TREE: u8 = 2;
pub const NAMESPACE_BINDING_SLOT: u8 = 3;
pub const NAMESPACE_BINDING_DIRECTORY: u8 = 4;
pub const IMAGE_REQUEST_LEN: usize = size_of::<ImageRequest>();
pub const SPAWN_REQUEST_LEN: usize = size_of::<SpawnRequest>();
pub const STARTUP_MAX: usize = 4096;

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Wire)]
pub struct ChannelGrant {
    pub id: HandleID,
    pub mode: GrantMode,
}

impl ChannelGrant {
    pub const NONE: Self = Self { id: HandleID::NONE, mode: GrantMode::Inherit };

    pub const fn inherit(id: HandleID) -> Self { Self { id, mode: GrantMode::Inherit } }

    pub const fn explicit(id: HandleID) -> Self { Self { id, mode: GrantMode::Explicit } }
}

#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Wire)]
pub enum RootMode {
    Inherit = 0,
    Install = 1,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Wire)]
pub struct ImageRequest {
    pub name_ptr: usize,
    pub name_len: usize,

    pub exec_handle: HandleID,
    pub interpreter: HandleID,
    pub cwd_handle: HandleID,
    pub source: ChannelGrant,
    pub sink: ChannelGrant,
    pub report: ChannelGrant,

    pub capabilities_ptr: usize,
    pub capabilities_len: usize,

    pub args_buffer_ptr: usize,
    pub args_buffer_len: usize,

    pub env_buffer_ptr: usize,
    pub env_buffer_len: usize,

    pub startup_ptr: usize,
    pub startup_len: usize,

    pub caught: ProcSignalSet,

    pub exec_path_ptr: usize,
    pub exec_path_len: usize,

    /// Caller-controlled invocation spelling. Excluded from args_buffer and never used for lookup.
    pub invocation_name_ptr: usize,
    pub invocation_name_len: usize,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Wire)]
pub struct SpawnRequest {
    pub root_handle: HandleID,
    pub root_rights: AccessRights,
    pub root_descendant_rights: AccessRights,
    pub cwd_rights: AccessRights,
    pub cwd_descendant_rights: AccessRights,
    pub start_suspended: bool,
    pub root_mode: RootMode,
    pub credentials: SpawnCredentials,
    pub pool: HandleID,
    pub task_group: ChannelGrant,
    pub image: ImageRequest,
}

const _: () = {
    use core::mem::offset_of;
    assert!(size_of::<ChannelGrant>() == 16);
    assert!(offset_of!(ImageRequest, source) == 40);
    assert!(offset_of!(ImageRequest, report) == 72);
    assert!(offset_of!(ImageRequest, capabilities_ptr) == 88);
    assert!(offset_of!(ImageRequest, startup_ptr) == 136);
    assert!(offset_of!(ImageRequest, caught) == 152);
    assert!(offset_of!(ImageRequest, exec_path_ptr) == 160);
    assert!(offset_of!(ImageRequest, invocation_name_ptr) == 176);
    assert!(IMAGE_REQUEST_LEN == 192);
    assert!(offset_of!(SpawnRequest, root_rights) == 8);
    assert!(offset_of!(SpawnRequest, start_suspended) == 12);
    assert!(offset_of!(SpawnRequest, root_mode) == 13);
    assert!(offset_of!(SpawnRequest, credentials) == 16);
    assert!(offset_of!(SpawnRequest, pool) == 24);
    assert!(offset_of!(SpawnRequest, task_group) == 32);
    assert!(offset_of!(SpawnRequest, image) == 48);
    assert!(SPAWN_REQUEST_LEN == 240);
};

/// Decode an ImageRequest copied in from the caller. The buffer must be exactly IMAGE_REQUEST_LEN bytes.
pub fn decode_image_request(b: &[u8]) -> Result<ImageRequest, SysError> {
    if b.len() != IMAGE_REQUEST_LEN {
        return Err(SysError::InvalidArgument);
    }
    ImageRequest::decode(b, 0)
}

/// Decode a SpawnRequest copied in from the caller. The buffer must be exactly SPAWN_REQUEST_LEN bytes.
pub fn decode_spawn_request(b: &[u8]) -> Result<SpawnRequest, SysError> {
    if b.len() != SPAWN_REQUEST_LEN {
        return Err(SysError::InvalidArgument);
    }
    SpawnRequest::decode(b, 0)
}
