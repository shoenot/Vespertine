use alloc::boxed::Box;
use alloc::sync::Arc;
use core::any::Any;
use core::num::NonZeroUsize;

use async_trait::async_trait;
use vespertine_abi::{
    AccessRights, Delegation, FileStat, FsStats, ObjectType, UserID,
};

use super::{
    Child,
    Directory,
    Published,
    TreeClock,
};
use crate::object::fs::directory::FILE_RIGHTS;
use crate::object::fs::watch::Changes;
use crate::object::help::RightsWrapper;
use crate::object::invoke::InvocationError;
use crate::object::vfs::FileDescription;
use crate::object::{
    HandleEntry,
    InvocationResult,
};
use crate::storage::fs::backing::*;

#[derive(Debug)]
struct ServiceBackingDir(Arc<Directory>);

impl RootIssuer for Arc<Directory> {
    fn issue(&self) -> (Identity, DirRef) { (self.clone(), Arc::new(ServiceBackingDir(self.clone()))) }
}

#[async_trait]
impl AncestryClock for TreeClock {
    async fn epoch(&self) -> InvocationResult<u64> { Ok(*self.0.read()) }
}

#[async_trait]
impl BackingDirectory for ServiceBackingDir {
    fn as_any(&self) -> &dyn Any { self }

    fn clock(&self) -> ClockRef { self.0.clock.clone() }

    fn changes(&self) -> Option<Arc<Changes>> { Some(self.0.changes.clone()) }

    async fn check_live(&self) -> InvocationResult<()> { self.0.check_live() }

    async fn authorize_directory(&self, available: Rights, request: OpenRequest) -> InvocationResult<Rights> {
        self.0.check_live()?;
        request.authorize(ObjectType::Directory, available)
    }

    async fn lookup(&self, name: Name<'_>, parent: Rights) -> InvocationResult<Entry> {
        parent.here.err_if_no(AccessRights::TRAVERSE)?;
        Ok(match self.0.child(name)? {
            Child::Directory(dir) => Entry::Directory { id: dir.clone(), dir: Arc::new(Self(dir)) },
            Child::File(file) => Entry::Object { id: file, kind: ObjectType::File },
            Child::Object(published) => Entry::Object { id: published.id, kind: published.object.object_type() },
            Child::Mount(mount) => Entry::Mount(mount),
        })
    }

    async fn open_child(&self, name: Name<'_>, parent: Rights, request: OpenRequest) -> InvocationResult<BackingOpened> {
        parent.here.err_if_no(AccessRights::TRAVERSE)?;
        let published = match self.0.child(name)? {
            Child::Directory(dir) => {
                let rights = request.authorize(ObjectType::Directory, Rights::new(parent.below, parent.below))?;
                return Ok(BackingOpened { value: OpenValue::Directory { id: dir.clone(), dir: Arc::new(Self(dir)) }, rights });
            },
            Child::File(file) => {
                let available = Rights::new(parent.below & FILE_RIGHTS, AccessRights::new());
                let rights = request.authorize(ObjectType::File, available)?;
                let description = Arc::new(FileDescription::new(file.clone()));
                return Ok(BackingOpened {
                    value: OpenValue::Object { id: file, description, delegation: Delegation::Inheritable },
                    rights,
                });
            },
            Child::Object(published) => published,
            Child::Mount(mount) => {
                let rights = mount.dir.authorize_directory(Rights::new(parent.below, parent.below), request).await?;
                return Ok(BackingOpened { value: OpenValue::Mount(mount), rights });
            },
        };
        let available = Rights::new(parent.below & published.rights, AccessRights::new());
        let rights = request.authorize(published.object.object_type(), available)?;
        Ok(BackingOpened {
            value: OpenValue::Object { id: published.id, description: published.object, delegation: published.delegation },
            rights,
        })
    }

    async fn stat(&self, _: Rights) -> InvocationResult<FileStat> { Ok(self.0.stat_value()) }

    /// everything at once: services can't be told apart by position if one goes away between pages
    async fn list(&self, held: Rights, offset: usize, _: NonZeroUsize) -> InvocationResult<Page> {
        held.here.err_if_no(AccessRights::LIST)?;
        Ok(Page { entries: self.0.list_entries(offset)?, more: false })
    }

    async fn unlink(&self, name: Name<'_>, held: Rights, kind: RemoveKind, at: CommitAt) -> InvocationResult<()> {
        held.here.err_if_no(AccessRights::REMOVE)?;
        self.0.remove(name, kind, at)
    }

    async fn create(&self, name: Name<'_>, parent: Rights, kind: CreateKind, _: UserID, at: CommitAt) -> InvocationResult<BackingOpened> {
        parent.here.err_if_no(AccessRights::CREATE)?;
        let CreateKind::Directory = kind else { return Err(InvocationError::UnsupportedOperation) };
        let dir = Arc::new(Directory::in_tree(self.0.clock.clone()));
        self.0.insert(name, Child::Directory(dir.clone()), at)?;
        Ok(BackingOpened {
            value: OpenValue::Directory { id: dir.clone(), dir: Arc::new(Self(dir)) },
            rights: Rights::new(parent.below, AccessRights::new()),
        })
    }

    async fn publish(&self, name: Name<'_>, parent: Rights, object: HandleEntry) -> InvocationResult<()> {
        parent.here.err_if_no(AccessRights::CREATE)?;
        self.0.insert(name, Child::Object(Published::new(object)), CommitAt::HeldDirectory)
    }

    async fn rename(
        &self, _: Name<'_>, _: Rights, _: &dyn BackingDirectory, _: Name<'_>, _: Rights, _: RenameOptions, _: CommitAt,
    ) -> InvocationResult<()> {
        Err(InvocationError::UnsupportedOperation)
    }

    async fn fs_stats(&self) -> InvocationResult<FsStats> { Err(InvocationError::UnsupportedOperation) }
}
