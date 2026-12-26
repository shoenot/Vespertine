use alloc::boxed::Box;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::any::Any;
use core::num::NonZeroUsize;

use async_trait::async_trait;
use vespertine_abi::{
    AccessRights,
    DirEntryType,
    FileStat,
    FsStats,
    ObjectType,
    UserID,
};

use super::Directory;
use crate::object::InvocationResult;
use crate::object::help::RightsWrapper;
use crate::object::invoke::InvocationError;
use crate::storage::fs::backing::*;

#[derive(Debug)]
struct ServiceBackingDir(Arc<Directory>);

impl RootIssuer for Arc<Directory> {
    fn issue(&self) -> (Identity, DirRef) { (self.clone(), Arc::new(ServiceBackingDir(self.clone()))) }
}

#[async_trait]
impl AncestryClock for Directory {
    async fn epoch(&self) -> InvocationResult<u64> { Ok(self.namespace_epoch()) }
}

#[async_trait]
impl BackingDirectory for ServiceBackingDir {
    fn as_any(&self) -> &dyn Any { self }
    fn clock(&self) -> ClockRef { self.0.clone() }
    async fn check_live(&self) -> InvocationResult<()> { Ok(()) }
    async fn authorize_directory(&self, available: Rights, request: OpenRequest) -> InvocationResult<Rights> {
        request.authorize(ObjectType::Directory, available)
    }
    async fn lookup(&self, name: Name<'_>, parent: Rights) -> InvocationResult<Entry> {
        parent.here.err_if_no(AccessRights::TRAVERSE)?;
        let published = self.0.published(name)?;
        Ok(Entry::Object { id: published.id, kind: published.object.object_type() })
    }
    async fn open_child(&self, name: Name<'_>, parent: Rights, request: OpenRequest) -> InvocationResult<BackingOpened> {
        parent.here.err_if_no(AccessRights::TRAVERSE)?;
        let published = self.0.published(name)?;
        let available = Rights::new(parent.below & published.rights, AccessRights::new());
        let rights = request.authorize(published.object.object_type(), available)?;
        Ok(BackingOpened {
            value: OpenValue::Object { id: published.id, description: published.object, delegation: published.delegation },
            rights,
        })
    }
    async fn stat(&self, _: Rights) -> InvocationResult<FileStat> { Ok(self.0.stat_value()) }
    async fn list(&self, held: Rights, offset: usize, limit: NonZeroUsize) -> InvocationResult<Page> {
        held.here.err_if_no(AccessRights::LIST)?;
        let tree = self.0.tree.read();
        let remaining = tree.len().saturating_sub(offset);
        let count = remaining.min(limit.get());
        let mut entries = Vec::new();
        entries.try_reserve_exact(count).map_err(|_| InvocationError::OutOfMemory)?;
        for (name, published) in tree.iter().skip(offset).take(count) {
            let kind = match published.object.object_type() {
                ObjectType::File => DirEntryType::File,
                _ => DirEntryType::Object,
            };
            entries.push((String::from(name.name.as_ref()), kind));
        }
        Ok(Page { entries, next: (remaining > count).then(|| offset + count) })
    }
    async fn unlink(&self, name: Name<'_>, held: Rights, kind: RemoveKind, at: CommitAt) -> InvocationResult<()> {
        held.here.err_if_no(AccessRights::REMOVE)?;
        match kind {
            RemoveKind::File => self.0.remove(name, at),
            RemoveKind::Directory => Err(InvocationError::UnsupportedOperation),
        }
    }
    async fn create(&self, _: Name<'_>, _: Rights, _: CreateKind, _: UserID, _: CommitAt) -> InvocationResult<BackingOpened> {
        Err(InvocationError::UnsupportedOperation)
    }
    async fn rename(
        &self, _: Name<'_>, _: Rights, _: &dyn BackingDirectory, _: Name<'_>, _: Rights, _: RenameOptions, _: CommitAt,
    ) -> InvocationResult<()> {
        Err(InvocationError::UnsupportedOperation)
    }

    async fn fs_stats(&self) -> InvocationResult<FsStats> { Err(InvocationError::UnsupportedOperation) }
}
