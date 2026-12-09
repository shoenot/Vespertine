use core::any::Any;
use core::num::NonZeroUsize;

use super::*;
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
    Rights,
};
use crate::storage::fs::ext2::Ext2Access;

#[derive(Debug)]
pub(in crate::storage::fs::ext2) struct Ext2BackingDir {
    dir: Arc<Ext2Directory>,
    access: Arc<Ext2Access>,
}

impl Ext2BackingDir {
    pub(in crate::storage::fs::ext2) fn issued_root(dir: Arc<Ext2Directory>, user: UserID) -> DirRef {
        let access = dir.fs.issue_access(user);
        Arc::new(Self { dir, access })
    }

    fn child(&self, dir: Arc<Ext2Directory>) -> DirRef { Arc::new(Self { dir, access: self.access.clone() }) }

    fn available(&self, parent: Rights) -> InvocationResult<Rights> {
        let permissions = self.dir.live_permissions()?;
        Ok(Rights::new(parent.here & self.access.rights(&self.dir.fs, permissions), parent.below))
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

    async fn check_live(&self) -> InvocationResult<()> { self.dir.live_permissions().map(|_| ()) }

    async fn authorize_directory(&self, available: Rights, request: OpenRequest) -> InvocationResult<Rights> {
        request.authorize(ObjectType::Directory, self.available(available)?)
    }

    async fn lookup(&self, name: Name<'_>, parent: Rights) -> InvocationResult<Entry> {
        let _guard = self.dir.fs.namespace_lock.lock().await;
        self.available(parent)?.here.err_if_no(AccessRights::TRAVERSE)?;
        Ok(match self.dir.lookup_entry_locked(name.as_str()).await? {
            Ext2Entry::Directory(dir) => Entry::Directory { id: dir.clone(), dir: self.child(dir) },
            Ext2Entry::File(file) => Entry::Object { id: file, kind: ObjectType::File },
        })
    }

    async fn open_child(&self, name: Name<'_>, parent: Rights, request: OpenRequest) -> InvocationResult<BackingOpened> {
        let _guard = self.dir.fs.namespace_lock.lock().await;
        self.available(parent)?.here.err_if_no(AccessRights::TRAVERSE)?;
        match self.dir.lookup_entry_locked(name.as_str()).await? {
            Ext2Entry::Directory(dir) => {
                let here = parent.below & self.access.rights(&dir.fs, dir.live_permissions()?);
                let rights = request.authorize(ObjectType::Directory, Rights::new(here, parent.below))?;
                Ok(BackingOpened { value: OpenValue::Directory { id: dir.clone(), dir: self.child(dir) }, rights })
            },
            Ext2Entry::File(file) => {
                let snapshot = file.access_snapshot();
                let here = parent.below & self.access.rights(&self.dir.fs, snapshot.permissions);
                let rights = request.authorize(ObjectType::File, Rights::new(here, AccessRights::new()))?;
                if rights.here.contains(AccessRights::WRITE) && file.file_vmo.is_executing() {
                    return Err(InvocationError::TextBusy);
                }
                let description = Arc::new(FileDescription::from_access_snapshot(file.clone(), snapshot));
                Ok(BackingOpened { value: OpenValue::Object { id: file, description }, rights })
            },
        }
    }

    async fn stat(&self, _: Rights) -> InvocationResult<FileStat> { self.dir.stat_value() }

    async fn list(&self, held: Rights, offset: usize, limit: NonZeroUsize) -> InvocationResult<Page> {
        let _guard = self.dir.fs.namespace_lock.lock().await;
        self.available(held)?.here.err_if_no(AccessRights::LIST)?;
        Ok(self.dir.list_page_locked(offset, limit.get()).await?)
    }

    async fn create(&self, name: Name<'_>, parent: Rights, kind: CreateKind, _caller: UserID, at: CommitAt) -> InvocationResult<BackingOpened> {
        let _guard = self.dir.fs.begin_namespace_mutation(at).await?;
        let parent = self.available(parent)?;
        parent.here.err_if_no(AccessRights::CREATE)?;
        // what's created through a grant belongs to the account the grant was issued for
        let owner = self.access.user;
        let (value, here) = match kind {
            CreateKind::File => {
                let file = self.dir.create_file_locked(name.as_str(), owner).await?;
                let snapshot = file.access_snapshot();
                let mut here = self.access.rights(&self.dir.fs, snapshot.permissions);
                if !parent.here.contains(AccessRights::MUTATE) {
                    here = here.difference(AccessRights::MUTATE);
                }
                let description = Arc::new(FileDescription::from_access_snapshot(file.clone(), snapshot));
                (OpenValue::Object { id: file, description }, here)
            },
            CreateKind::Directory => {
                let dir = self.dir.create_dir_locked(name.as_str(), owner).await?;
                let inode = *dir.inode_data.read();
                let here = self.access.rights(&dir.fs, directory_permissions(inode.uid, inode.mode));
                (OpenValue::Directory { id: dir.clone(), dir: self.child(dir) }, here)
            },
        };
        Ok(BackingOpened { value, rights: Rights::new(parent.below & here, AccessRights::new()) })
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
        &self, from: Name<'_>, source: Rights, destination: &dyn BackingDirectory, to: Name<'_>, target: Rights, directory_required: bool,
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
        self.dir.rename_ext2_child_locked(from.as_str(), &dest.dir, to.as_str(), target.here, directory_required).await
    }
}
