use crate::{AccessRights, HandleID, ProcSignalSet, SpawnCredentials, define_bitflags};

pub const PROC_NAME_LEN_MAX: usize = 128;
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

define_bitflags! {
    pub struct TransferFlags(u8) {
        INSTALL_VIEW    = 1 << 0;
        EXPLICIT_SOURCE = 1 << 1;
        EXPLICIT_SINK   = 1 << 2;
        EXPLICIT_REPORT = 1 << 3;
        EXPLICIT_GROUP  = 1 << 4;
    }
}

impl TransferFlags {
    pub const fn explicit_stdio() -> Self {
        Self::EXPLICIT_SOURCE.union(Self::EXPLICIT_SINK).union(Self::EXPLICIT_REPORT)
    }

    pub const SPAWN_FLAGS: Self = Self::explicit_stdio().union(Self::EXPLICIT_GROUP).union(Self::INSTALL_VIEW);
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct ImageRequest {
    pub name_ptr: usize,
    pub name_len: usize,

    pub exec_handle: HandleID,
    pub interpreter: HandleID,
    pub cwd_handle: HandleID,
    pub source: HandleID,
    pub sink: HandleID,
    pub report: HandleID,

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

    pub transfer_flags: TransferFlags,
    /// Caller-controlled invocation spelling. Excluded from args_buffer and never used for lookup.
    pub invocation_name_ptr: usize,
    pub invocation_name_len: usize,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct SpawnRequest {
    pub root_handle: HandleID,
    pub root_rights: AccessRights,
    pub root_descendant_rights: AccessRights,
    pub cwd_rights: AccessRights,
    pub cwd_descendant_rights: AccessRights,
    pub start_suspended: bool,
    pub credentials: SpawnCredentials,
    pub pool: HandleID,
    pub task_group: HandleID,
    pub image: ImageRequest,
}

const _: () = {
    use core::mem::offset_of;
    assert!(size_of::<TransferFlags>() == 1);
    assert!(offset_of!(ImageRequest, transfer_flags) == 152);
    assert!(offset_of!(ImageRequest, invocation_name_ptr) == 160);
    assert!(IMAGE_REQUEST_LEN == 176);
    assert!(offset_of!(ImageRequest, exec_path_ptr) == 136);
    assert!(offset_of!(ImageRequest, report) == 56);
    assert!(offset_of!(ImageRequest, startup_ptr) == 112);
    assert!(offset_of!(ImageRequest, caught) == 128);
    assert!(SPAWN_REQUEST_LEN == 216);
    assert!(offset_of!(SpawnRequest, root_rights) == 8);
    assert!(offset_of!(SpawnRequest, credentials) == 16);
    assert!(offset_of!(SpawnRequest, pool) == 24);
    assert!(offset_of!(SpawnRequest, task_group) == 32);
    assert!(offset_of!(SpawnRequest, image) == 40);
    assert!(offset_of!(SpawnRequest, image) + IMAGE_REQUEST_LEN == SPAWN_REQUEST_LEN);
};

