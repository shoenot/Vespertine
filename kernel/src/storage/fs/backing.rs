use alloc::boxed::Box;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::any::Any;
use core::fmt::Debug;
use core::num::NonZeroUsize;

use async_trait::async_trait;
use vespertine_abi::{
    ACCEPT_ANY,
    AccessRights,
    Delegation,
    DirEntryType,
    FileStat,
    FsStats,
    ObjectType,
    UserID,
    accept_bit,
};

use crate::object::fs::watch::Changes;
use crate::object::invoke::InvocationError;
use crate::object::{
    FileMetadataChange,
    HandleEntry,
    InvocationResult,
    KObj,
};

pub trait RootIssuer: Debug + Send + Sync {
    fn issue(&self) -> (Identity, DirRef);
}

pub type DirRef = Arc<dyn BackingDirectory>;
pub type ClockRef = Arc<dyn AncestryClock>;

pub const NAME_MAX: usize = 254;

#[derive(Clone, Copy, Debug)]
pub struct Name<'a>(&'a str);

impl<'a> Name<'a> {
    pub fn new(raw: &'a str) -> InvocationResult<Self> {
        if raw.is_empty() || raw == "." || raw == ".." || raw.contains('/') || raw.as_bytes().contains(&0) {
            return Err(InvocationError::InvalidArgument);
        }
        if raw.len() > NAME_MAX {
            return Err(InvocationError::NameTooLong);
        };
        Ok(Self(raw))
    }

    pub fn as_str(self) -> &'a str { self.0 }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rights {
    pub here: AccessRights,
    pub below: AccessRights,
}

impl Rights {
    pub(crate) fn for_tree(ceiling: AccessRights) -> Self { Self::new(ceiling.directory_operations(), ceiling) }

    pub const fn new(here: AccessRights, below: AccessRights) -> Self { Self { here, below } }

    pub fn limited_by(self, other: Self) -> Self { Self::new(self.here & other.here, self.below & other.below) }

    pub fn require(self, wanted: Self) -> InvocationResult<Self> {
        if self.here.contains(wanted.here) && self.below.contains(wanted.below) { Ok(wanted) } else { Err(InvocationError::AccessDenied) }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct OpenRequest {
    /// ACCEPT_* bits, or types this open may return
    pub accept: u8,
    pub links: vespertine_abi::LinkPolicy,
    /// rights for anything that isn't a dir
    pub object: Rights,
    pub optional: AccessRights,
    pub directory: Rights,
}

impl OpenRequest {
    pub const fn exact(expected: Option<ObjectType>, authority: Rights) -> Self {
        let accept = match expected {
            Some(kind) => accept_bit(kind),
            None => ACCEPT_ANY,
        };
        Self { accept, links: vespertine_abi::LinkPolicy::Reject, object: authority, optional: AccessRights::new(), directory: authority }
    }

    pub fn authorize(self, kind: ObjectType, available: Rights) -> InvocationResult<Rights> {
        if self.accept & accept_bit(kind) == 0 {
            return Err(InvocationError::TypeMismatch);
        }
        let (wanted, optional) = match kind {
            ObjectType::Directory => (self.directory, AccessRights::new()),
            _ => (self.object, self.optional),
        };
        if kind != ObjectType::Directory && !wanted.below.is_empty() {
            return Err(InvocationError::TypeMismatch);
        }
        let granted = available.require(wanted)?;
        Ok(Rights::new(granted.here | (available.here & optional), granted.below))
    }
}

#[async_trait]
pub trait AncestryClock: Send + Sync + Debug {
    async fn epoch(&self) -> InvocationResult<u64>;
}

pub type Identity = Arc<dyn Any + Send + Sync>;

#[derive(Debug, Clone)]
pub struct Mount {
    pub id: Identity,
    pub dir: DirRef,
}

#[derive(Debug, Clone)]
pub enum Entry {
    Directory { id: Identity, dir: DirRef },
    Object { id: Identity, kind: ObjectType },
    Mount(Mount),
}

impl Entry {
    pub fn id(&self) -> &Identity {
        match self {
            Self::Directory { id, .. } | Self::Object { id, .. } | Self::Mount(Mount { id, .. }) => id,
        }
    }
}

pub enum OpenValue {
    Directory { id: Identity, dir: DirRef },
    Object { id: Identity, description: KObj, delegation: Delegation },
    Mount(Mount),
}

pub struct BackingOpened {
    pub value: OpenValue,
    pub rights: Rights,
}

#[derive(Clone, Copy)]
pub enum CreateKind {
    File,
    Directory,
}

#[derive(Clone, Copy)]
pub enum RemoveKind {
    File,
    Directory,
}

#[derive(Clone, Copy)]
pub enum CommitAt {
    HeldDirectory,
    Epoch(u64),
}

#[derive(Clone, Copy)]
pub struct RenameOptions {
    pub directory_required: bool,
    /// whether the new name may already exist
    pub replace: bool,
}

pub struct ListedEntry {
    pub name: String,
    pub kind: DirEntryType,
    /// the offset that resumes a listing after this entry
    pub next: usize,
}

pub struct Page {
    pub entries: Vec<ListedEntry>,
    pub more: bool,
}

#[async_trait]
pub trait BackingDirectory: Debug + Send + Sync {
    fn as_any(&self) -> &dyn Any;

    fn clock(&self) -> ClockRef;

    fn changes(&self) -> Option<Arc<Changes>> { None }

    async fn check_live(&self) -> InvocationResult<()>;

    async fn authorize_directory(&self, available: Rights, request: OpenRequest) -> InvocationResult<Rights>;

    async fn lookup(&self, name: Name<'_>, parent: Rights) -> InvocationResult<Entry>;

    async fn open_child(&self, name: Name<'_>, parent: Rights, request: OpenRequest) -> InvocationResult<BackingOpened>;

    async fn matches_child(&self, name: Name<'_>, saved: &Identity, parent: Rights) -> InvocationResult<bool> {
        match self.lookup(name, parent).await {
            Ok(entry) => Ok(Arc::ptr_eq(entry.id(), saved)),
            Err(InvocationError::PathNotFound) => Ok(false),
            Err(error) => Err(error),
        }
    }

    async fn stat(&self, held: Rights) -> InvocationResult<FileStat>;

    async fn list(&self, held: Rights, offset: usize, limit: NonZeroUsize) -> InvocationResult<Page>;

    async fn create(
        &self, name: Name<'_>, parent: Rights, kind: CreateKind, owner: UserID, at: CommitAt,
    ) -> InvocationResult<BackingOpened>;

    async fn publish(&self, _name: Name<'_>, _parent: Rights, _object: HandleEntry) -> InvocationResult<()> {
        Err(InvocationError::UnsupportedOperation)
    }

    async fn symlink(&self, _name: Name<'_>, _parent: Rights, _target: &str, _owner: UserID, _at: CommitAt) -> InvocationResult<()> {
        Err(InvocationError::UnsupportedOperation)
    }

    async fn read_link(&self, _name: Name<'_>, _parent: Rights) -> InvocationResult<String> {
        Err(InvocationError::UnsupportedOperation)
    }

    async fn unlink(&self, name: Name<'_>, parent: Rights, kind: RemoveKind, at: CommitAt) -> InvocationResult<()>;

    async fn rename(
        &self, from: Name<'_>, source: Rights, destination: &dyn BackingDirectory, to: Name<'_>, target: Rights, options: RenameOptions,
        at: CommitAt,
    ) -> InvocationResult<()>;

    async fn link(
        &self, _from: Name<'_>, _source: Rights, _destination: &dyn BackingDirectory, _to: Name<'_>, _target: Rights, _at: CommitAt,
    ) -> InvocationResult<()> {
        Err(InvocationError::UnsupportedOperation)
    }

    async fn fs_stats(&self) -> InvocationResult<FsStats> { Err(InvocationError::UnsupportedOperation) }

    /// makes finished changes to the directory's names durable
    async fn sync(&self) -> InvocationResult<()> { Err(InvocationError::UnsupportedOperation) }

    async fn change_metadata(&self, _held: Rights, _change: FileMetadataChange) -> InvocationResult<()> {
        Err(InvocationError::UnsupportedOperation)
    }
}
