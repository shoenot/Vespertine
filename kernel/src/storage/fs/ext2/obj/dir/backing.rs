use core::any::Any;
use core::num::NonZeroUsize;

use vespertine_abi::{
    Delegation,
    FsStats,
    LinkPolicy,
};

use super::*;
use crate::object::FileMetadataChange;
use crate::storage::fs::backing::{
    AncestryClock,
    BackingDirectory,
    BackingOpened,
    ClockRef,
    CommitAt,
    CreateKind,
    DirRef,
    Entry,
    Name,
    OpenRequest,
    OpenValue,
    Page,
    RemoveKind,
    RenameOptions,
    Rights,
};

#[derive(Debug)]
pub(in crate::storage::fs::ext2) struct Ext2BackingDir {
    dir: Arc<Ext2Directory>,
}

impl Ext2BackingDir {
    pub(in crate::storage::fs::ext2) fn issued_root(dir: Arc<Ext2Directory>) -> DirRef { Arc::new(Self { dir }) }

    fn child(&self, dir: Arc<Ext2Directory>) -> DirRef { Arc::new(Self { dir }) }

    /// mode bits are metadata: what a grant reaches is decided by its ceiling alone
    fn available(&self, parent: Rights) -> InvocationResult<Rights> {
        self.dir.check_live()?;
        Ok(parent)
    }

    async fn change_metadata(&self, held: Rights, change: FileMetadataChange) -> InvocationResult<()> {
        let _guard = self.dir.fs.namespace_lock.lock().await;
        self.available(held)?.here.err_if_no(AccessRights::MUTATE)?;
        let FileMetadataChange::Times { accessed, modified } = change else {
            return Err(InvocationError::UnsupportedOperation);
        };
        let mut inode = *self.dir.inode_data.read();
        if !inode.apply_times(accessed, modified, get_realtime().0 as u32)? {
            return Ok(());
        }
        self.dir.fs.write_inode(self.dir.inode_num, &inode).await?;
        *self.dir.inode_data.write() = inode;
        Ok(())
    }
}

#[async_trait]
impl AncestryClock for Ext2FileSystem {
    async fn epoch(&self) -> InvocationResult<u64> { Ok(self.namespace_epoch().await) }
}

#[async_trait]
impl BackingDirectory for Ext2BackingDir {
    fn as_any(&self) -> &dyn Any { self }
    fn clock(&self) -> ClockRef { self.dir.fs.clone() }
    fn changes(&self) -> Option<Arc<Changes>> { Some(self.dir.changes.clone()) }

    async fn check_live(&self) -> InvocationResult<()> { self.dir.check_live() }

    async fn authorize_directory(&self, available: Rights, request: OpenRequest) -> InvocationResult<Rights> {
        request.authorize(ObjectType::Directory, self.available(available)?)
    }

    async fn lookup(&self, name: Name<'_>, parent: Rights) -> InvocationResult<Entry> {
        let _guard = self.dir.fs.namespace_lock.lock().await;
        self.available(parent)?.here.err_if_no(AccessRights::TRAVERSE)?;
        Ok(match self.dir.lookup_entry_locked(name.as_str()).await? {
            Ext2Entry::Directory(dir) => Entry::Directory { id: dir.clone(), dir: self.child(dir) },
            Ext2Entry::File(file) if file.inode_data.read().is_symlink() => return Err(InvocationError::SymlinkLoop),
            Ext2Entry::File(file) => Entry::Object { id: file, kind: ObjectType::File },
        })
    }

    async fn open_child(&self, name: Name<'_>, parent: Rights, request: OpenRequest) -> InvocationResult<BackingOpened> {
        let _guard = self.dir.fs.namespace_lock.lock().await;
        self.available(parent)?.here.err_if_no(AccessRights::TRAVERSE)?;
        match self.dir.lookup_entry_locked(name.as_str()).await? {
            Ext2Entry::Directory(dir) => {
                dir.check_live()?;
                let rights = request.authorize(ObjectType::Directory, Rights::new(parent.below, parent.below))?;
                Ok(BackingOpened { value: OpenValue::Directory { id: dir.clone(), dir: self.child(dir) }, rights })
            },
            Ext2Entry::File(file) if file.inode_data.read().is_symlink() => {
                if request.links != LinkPolicy::Inspect {
                    return Err(InvocationError::SymlinkLoop);
                }
                let rights = request.authorize(
                    ObjectType::Symlink,
                    Rights::new(parent.below & (AccessRights::READ | AccessRights::MUTATE), AccessRights::new()),
                )?;
                let description = Arc::new(super::super::file::Symlink(file.clone()));
                Ok(BackingOpened { value: OpenValue::Object { id: file, description, delegation: Delegation::Local }, rights })
            },
            Ext2Entry::File(file) => {
                let rights = request.authorize(ObjectType::File, Rights::new(parent.below, AccessRights::new()))?;
                if rights.here.contains(AccessRights::WRITE) && file.file_vmo.is_executing() {
                    return Err(InvocationError::TextBusy);
                }
                let description = Arc::new(FileDescription::new(file.clone()));
                Ok(BackingOpened { value: OpenValue::Object { id: file, description, delegation: Delegation::Inheritable }, rights })
            },
        }
    }

    async fn stat(&self, _: Rights) -> InvocationResult<FileStat> { self.dir.stat_value() }

    async fn list(&self, held: Rights, offset: usize, limit: NonZeroUsize) -> InvocationResult<Page> {
        let _guard = self.dir.fs.namespace_lock.lock().await;
        self.available(held)?.here.err_if_no(AccessRights::LIST)?;
        Ok(self.dir.list_page_locked(offset, limit.get()).await?)
    }

    async fn create(
        &self, name: Name<'_>, parent: Rights, kind: CreateKind, caller: UserID, at: CommitAt,
    ) -> InvocationResult<BackingOpened> {
        let _guard = self.dir.fs.begin_namespace_mutation(at).await?;
        let parent = self.available(parent)?;
        parent.here.err_if_no(AccessRights::CREATE)?;
        // the owner is a label for POSIX tools: the creating process's user, the way unix stamps it
        let (value, here) = match kind {
            CreateKind::File => {
                let file = self.dir.create_file_locked(name.as_str(), caller).await?;
                let mut here = parent.below;
                if !parent.here.contains(AccessRights::MUTATE) {
                    here = here.difference(AccessRights::MUTATE);
                }
                let description = Arc::new(FileDescription::new(file.clone()));
                (OpenValue::Object { id: file, description, delegation: Delegation::Inheritable }, here)
            },
            CreateKind::Directory => {
                let dir = self.dir.create_dir_locked(name.as_str(), caller).await?;
                (OpenValue::Directory { id: dir.clone(), dir: self.child(dir) }, parent.below)
            },
        };
        Ok(BackingOpened { value, rights: Rights::new(here, AccessRights::new()) })
    }

    async fn symlink(&self, name: Name<'_>, parent: Rights, target: &str, owner: UserID, at: CommitAt) -> InvocationResult<()> {
        let _guard = self.dir.fs.begin_namespace_mutation(at).await?;
        self.available(parent)?.here.err_if_no(AccessRights::CREATE)?;
        self.dir.create_leaf_locked(name.as_str(), owner, Some(target)).await.map(drop)
    }

    async fn read_link(&self, name: Name<'_>, parent: Rights) -> InvocationResult<String> {
        let _guard = self.dir.fs.namespace_lock.lock().await;
        self.available(parent)?.here.err_if_no(AccessRights::TRAVERSE)?;
        let Ext2Entry::File(file) = self.dir.lookup_entry_locked(name.as_str()).await? else {
            return Err(InvocationError::InvalidArgument);
        };
        file.link_target().await
    }

    async fn unlink(&self, name: Name<'_>, parent: Rights, kind: RemoveKind, at: CommitAt) -> InvocationResult<()> {
        let _guard = self.dir.fs.begin_namespace_mutation(at).await?;
        self.available(parent)?.here.err_if_no(AccessRights::REMOVE)?;
        match kind {
            RemoveKind::File => self.dir.unlink_file_locked(name.as_str()).await,
            RemoveKind::Directory => self.dir.remove_dir_locked(name.as_str()).await,
        }
    }

    async fn rename(
        &self, from: Name<'_>, source: Rights, destination: &dyn BackingDirectory, to: Name<'_>, target: Rights, options: RenameOptions,
        at: CommitAt,
    ) -> InvocationResult<()> {
        let dest = destination.as_any().downcast_ref::<Self>().ok_or(InvocationError::CrossDeviceLink)?;
        if !Arc::ptr_eq(&self.dir.fs, &dest.dir.fs) {
            return Err(InvocationError::CrossDeviceLink);
        }
        let _guard = self.dir.fs.begin_namespace_mutation(at).await?;
        self.available(source)?.here.err_if_no(AccessRights::REMOVE)?;
        let target = dest.available(target)?;
        target.here.err_if_no(AccessRights::CREATE)?;
        self.dir.rename_ext2_child_locked(from.as_str(), &dest.dir, to.as_str(), target.here, options).await
    }

    async fn link(
        &self, from: Name<'_>, source: Rights, destination: &dyn BackingDirectory, to: Name<'_>, target: Rights, at: CommitAt,
    ) -> InvocationResult<()> {
        let dest = destination.as_any().downcast_ref::<Self>().ok_or(InvocationError::CrossDeviceLink)?;
        if !Arc::ptr_eq(&self.dir.fs, &dest.dir.fs) {
            return Err(InvocationError::CrossDeviceLink);
        }
        let _guard = self.dir.fs.begin_namespace_mutation(at).await?;
        // whoever can reach the new name gets the file from there, so only someone with full rights to it can hand it out
        self.available(source)?.below.err_if_no(AccessRights::READ | AccessRights::WRITE | AccessRights::MUTATE)?;
        let target = dest.available(target)?;
        target.here.err_if_no(AccessRights::CREATE)?;
        // same as for creating a file
        target.below.err_if_no(AccessRights::READ | AccessRights::WRITE)?;
        self.dir.link_file_locked(from.as_str(), &dest.dir, to.as_str()).await
    }

    async fn fs_stats(&self) -> InvocationResult<FsStats> { Ok(self.dir.fs.stats()) }

    async fn sync(&self) -> InvocationResult<()> { self.dir.fs.flush_to_disk().await }
}
