use alloc::boxed::Box;

use async_trait::async_trait;
use vespertine_abi::{
    Delegation, DirEntryType, DirectoryOp, FileOp, FileStat, FilesystemFlags, FilesystemKind, FsStats, HandleID, Invocation
};

use super::*;
use crate::object::fs::directory::{
    Filename,
    start_backing_list,
    start_directory_list,
    validate_child_name,
};
use crate::object::invoke::output::{encode_file_stat, encode_fs_stat};
use crate::object::invoke::{
    InvocationError,
    InvokeContext,
};
use crate::object::namespace::copy_path;
use crate::object::{
    FileMetadataChange, HandleAuthority, HandleEntry, InvocationResult, KernelObject, TimeSet
};
use crate::process::current_process;
use crate::storage::fs::backing::{
    CommitAt,
    CreateKind,
    RemoveKind,
    RootIssuer,
};
use crate::read_consistently;

#[derive(Debug)]
pub(crate) struct ProcessNamespace(Arc<Namespace>);

#[derive(Debug)]
struct DirectoryLocation(Location);

#[derive(Debug)]
pub(crate) struct BackingGrant(TreeGrant);

impl BackingGrant {
    pub(crate) async fn issued(issuer: &dyn RootIssuer, volume: Option<Identity>, rights: Authority) -> InvocationResult<Self> {
        let (id, dir) = issuer.issue();
        dir.authorize_directory(rights, directory_request(rights.here, rights.below)).await?;
        Ok(Self(TreeGrant(Edge { node: Arc::new(Node::Backing { id, dir }), binding: None, volume, ceiling: rights, delegation: Delegation::Inheritable })))
    }

    pub(crate) fn into_entry(self) -> HandleEntry {
        self.into_entry_with(Delegation::Inheritable)
    }

    pub(crate) fn into_entry_with(
        self,
        limit: Delegation,
    ) -> HandleEntry {
        let delegation = self.0.0.delegation.min(limit);
        let held = self.0.0.ceiling;

        HandleEntry::new(
            Arc::new(self),
            HandleAuthority::new(
                held.here,
                held.below,
                delegation,
            ),
        )
    }
}

#[async_trait]
impl KernelObject for BackingGrant {
    fn as_any(&self) -> &dyn core::any::Any { self }

    fn type_name(&self) -> &'static str { "NamespaceTreeGrant" }

    async fn invoke(&self, _: Invocation, _: HandleAuthority, _: InvokeContext<'_>) -> InvocationResult<usize> {
        Err(InvocationError::UnsupportedOperation)
    }

    fn project(&self, mode: Delegation) -> InvocationResult<Option<KObj>> {
        let edge = &self.0.0;

        Ok(edge.node.projected(mode).map(|node| {
            Arc::new(Self(TreeGrant(Edge {
                node: node.clone(),
                ..edge.clone()
            }))) as KObj
        }))
    }
}

pub(crate) struct CheckedBinding(Binding);

impl CheckedBinding {
    pub(crate) fn object(path: &str, entry: &HandleEntry, ceiling: R) -> InvocationResult<Self> {
        let entry = entry.attenuated(ceiling, NONE)?;
        if entry.object.object_type() == ObjectType::Directory ||
            entry.object.as_any().is::<BackingGrant>() ||
            entry.object.as_any().is::<ProcessNamespace>()
        {
            return Err(InvocationError::InvalidArgument);
        }
        // a file binds as the file, not as the binder's open of it
        let file = entry.object.as_any().downcast_ref::<FileDescription>().map(|description| description.file().clone());
        let node = match file {
            Some(file) => Node::File { id: Arc::new(()), file },
            None => Node::Object { id: Arc::new(()), kind: entry.object.object_type(), description: Some(entry.object) },
        };
        Ok(Self(Binding {
            at: AbsolutePathBuf::new(path)?,
            source: BindingSource::Object(ObjectGrant(Edge {
                binding: None,
                volume: None,
                node: Arc::new(node),
                ceiling: Authority::new(ceiling, NONE),
                delegation: entry.authority.delegation,
            })),
        }))
    }

    pub(crate) fn tree(path: &str, entry: &HandleEntry, ceiling: R, descendants: R) -> InvocationResult<Self> {
        let grant = entry.object.as_any().downcast_ref::<BackingGrant>().ok_or(InvocationError::InvalidArgument)?;
        entry.attenuated(ceiling, descendants)?;
        let mut edge = grant.0.0.clone();
        edge.delegation = edge.delegation.min(entry.authority.delegation);
        edge.ceiling = edge.ceiling.require(Authority::new(ceiling, descendants))?;
        Ok(Self(Binding { at: AbsolutePathBuf::new(path)?, source: BindingSource::Tree(TreeGrant(edge)) }))
    }

    pub(crate) fn directory(path: &str) -> InvocationResult<Self> {
        Ok(Self(Binding { at: AbsolutePathBuf::new(path)?, source: BindingSource::Directory }))
    }

    pub(crate) fn slot(path: &str, entry: &HandleEntry, ceiling: R) -> InvocationResult<Self> {
        let grant = entry.object.as_any().downcast_ref::<BackingGrant>().ok_or(InvocationError::InvalidArgument)?;
        let wanted = Authority::new(R::TRAVERSE | R::CREATE, ceiling);
        entry.attenuated(wanted.here, wanted.below)?;
        let parent = grant.0.0.ceiling.require(wanted)?;
        let Node::Backing { dir, .. } = grant.0.0.node.as_ref() else { return Err(InvocationError::InvalidArgument) };
        Ok(Self(Binding { at: AbsolutePathBuf::new(path)?, source: BindingSource::Slot(SlotGrant(Edge {
                node: Arc::new(Node::Slot { dir: dir.clone(), parent }),
                volume: grant.0.0.volume.clone(),
                binding: None,
                ceiling: Authority::new(ceiling, ceiling),
                delegation: grant.0.0.delegation.min(entry.authority.delegation),
            })),
        }))
    }
}

impl ProcessNamespace {
    pub(crate) fn build(bindings: Vec<CheckedBinding>) -> InvocationResult<HandleEntry> {
        let mut descendants = NONE;
        for binding in &bindings {
            let edge = match &binding.0.source {
                BindingSource::Object(grant) => &grant.0,
                BindingSource::Tree(grant) => &grant.0,
                BindingSource::Slot(grant) => &grant.0,
                BindingSource::Directory => continue,
            };
            descendants = descendants | edge.ceiling.here | edge.ceiling.below;
        }
        let namespace = Namespace::build(bindings.into_iter().map(|binding| binding.0))?;
        Ok(HandleEntry::new(Arc::new(Self(namespace)),
            HandleAuthority::new(
                SYNTHETIC_OPS,
                descendants,
                Delegation::Inheritable,
            ),
        ))
    }

    pub(crate) fn bootstrap() -> InvocationResult<(HandleEntry, HandleEntry)> {
        let entry = Self::build(Vec::new())?;
        let namespace = entry.object.as_any().downcast_ref::<Self>().expect("build returns a namespace");
        let cwd = DirectoryLocation(Location::root(&namespace.0));
        Ok((entry, HandleEntry::direct(Arc::new(cwd), SYNTHETIC_OPS)))
    }

    fn checked(&self, rights: R, descendants: R) -> NamespaceCap {
        let root_operations = rights & SYNTHETIC_OPS;
        NamespaceCap { namespace: self.0.clone(), held: Authority::new(root_operations, descendants) }
    }

    pub(crate) async fn validate_spawn(root: &HandleEntry, cwd: &HandleEntry) -> InvocationResult<()> {
        let namespace = root.object.as_any().downcast_ref::<Self>().ok_or(InvocationError::InvalidArgument)?;
        let start = DirectoryLocation::checked(cwd)?;
        let namespace = namespace.checked(root.authority.rights, root.authority.descendant_rights);
        let opened =
            namespace.open(Start::Cwd(&start), Path::new(".")?, OpenRequest::exact(Some(ObjectType::Directory), start.held)).await?;
        opened.directory()?;
        Ok(())
    }

    pub(crate) async fn export_for_volume(
        entry: &HandleEntry, path: &str, ceiling: R, volume: &Identity,
    ) -> InvocationResult<BackingGrant> {
        let ns = entry
            .object
            .as_any()
            .downcast_ref::<Self>()
            .ok_or(InvocationError::InvalidArgument)?
            .checked(entry.authority.rights, entry.authority.descendant_rights);
        let path = AbsolutePathBuf::new(path)?;
        let wanted = Authority::for_tree(ceiling);
        read_consistently!(attempt, {
            let request = directory_request(wanted.here, wanted.below);
            let source = ns.root().walk(attempt, Path::new(path.0.as_str())?, request).await?.directory()?;
            if !source.location.edge().volume.as_ref().is_some_and(|owner| Arc::ptr_eq(owner, volume)) {
                return Err(InvocationError::AccessDenied);
            }
            Ok(BackingGrant(source.export_tree(wanted).await?))
        })
    }
}

impl DirectoryLocation {
    fn checked(entry: &HandleEntry) -> InvocationResult<DirectoryCap> {
        let location = entry.object.as_any().downcast_ref::<Self>().ok_or(InvocationError::NotDirectory)?;
        Ok(DirectoryCap { location: location.0.clone(), held: Authority::new(entry.authority.rights, entry.authority.descendant_rights) })
    }
}

fn opened_entry(opened: Opened, limit: Delegation) -> InvocationResult<HandleEntry> {
    let location = match &opened {
        Opened::Directory(dir) => &dir.location,
        Opened::Object { location, .. } => location,
    };

    let delegation = location.edge().delegation.min(limit);

    match opened {
        Opened::Directory(directory) => Ok(HandleEntry::new(
            Arc::new(DirectoryLocation(directory.location)),
            HandleAuthority::new(directory.held.here, directory.held.below, delegation),
        )),
        Opened::Object { description, rights, .. } => {
            Ok(HandleEntry::new(description, HandleAuthority::direct(rights, delegation)))
        },
    }
}

#[async_trait]
impl KernelObject for ProcessNamespace {
    fn as_any(&self) -> &dyn core::any::Any { self }

    fn type_name(&self) -> &'static str { "Namespace" }

    async fn invoke(&self, op: Invocation, authority: HandleAuthority, ctx: InvokeContext<'_>) -> InvocationResult<usize> {
        let rights = authority.rights;
        let descendants = authority.descendant_rights;

        rights.err_if_no(R::TRAVERSE)?;
        let process = current_process().ok_or(InvocationError::InvalidHandle)?;
        let checked = self.checked(rights, descendants);
        let checked_cwd = |handle: HandleID, needed: bool| -> InvocationResult<Option<DirectoryCap>> {
            if !needed {
                return Ok(None);
            }
            let table = process.handles.read();
            Ok(Some(DirectoryLocation::checked(table.resolve_entry(handle, R::TRAVERSE)?)?))
        };
        let (start, ptr, len, request) = match op {
            Invocation::Directory(DirectoryOp::EditPath { start, path_ptr, path_len, edit }) => {
                let raw = copy_path(path_ptr, path_len, ctx)?;
                let cwd = checked_cwd(start, !raw.starts_with('/'))?;
                let start = cwd.as_ref().map_or(Start::Root, Start::Cwd);
                return match checked.edit(start, Path::new(&raw)?, edit, process.credentials.user()).await? {
                    Some(opened) => Ok(process.handles.write().insert_entry(opened_entry(opened, authority.delegation)?).0),
                    None => Ok(0),
                };
            },
            Invocation::Directory(DirectoryOp::RenamePath { start, from_ptr, from_len, to_ptr, to_len }) => {
                let from = copy_path(from_ptr, from_len, ctx)?;
                let to = copy_path(to_ptr, to_len, ctx)?;
                let cwd = checked_cwd(start, !from.starts_with('/') || !to.starts_with('/'))?;
                let start = cwd.as_ref().map_or(Start::Root, Start::Cwd);
                checked.rename(start, Path::new(&from)?, Path::new(&to)?).await?;
                return Ok(0);
            },
            Invocation::Directory(DirectoryOp::Resolve { start, path_ptr, path_len, rights }) => {
                (start, path_ptr, path_len, OpenRequest::exact(None, Authority::new(rights, NONE)))
            },
            Invocation::Directory(DirectoryOp::OpenTyped { start, path_ptr, path_len, rights, expected }) => {
                (start, path_ptr, path_len, OpenRequest::exact(Some(expected), Authority::new(rights, NONE)))
            },
            Invocation::Directory(DirectoryOp::OpenDirectory { start, path_ptr, path_len, rights, descendant_rights }) => {
                (start, path_ptr, path_len, OpenRequest::exact(Some(ObjectType::Directory), Authority::new(rights, descendant_rights)))
            },
            Invocation::Directory(DirectoryOp::OpenAny {
                start,
                path_ptr,
                path_len,
                accept,
                rights,
                optional,
                directory_rights,
                directory_descendants,
            }) => {
                let request = OpenRequest {
                    accept,
                    object: Authority::new(rights, NONE),
                    optional,
                    directory: Authority::new(directory_rights, directory_descendants),
                };
                (start, path_ptr, path_len, request)
            },
            _ => return Err(InvocationError::UnsupportedOperation),
        };
        let raw = copy_path(ptr, len, ctx)?;
        let cwd = checked_cwd(start, !raw.starts_with('/'))?;
        let start = cwd.as_ref().map_or(Start::Root, Start::Cwd);
        let opened = checked.open(start, Path::new(&raw)?, request).await?;
        let id = process.handles.write().insert_entry(opened_entry(opened, authority.delegation)?);
        Ok(id.0)
    }

    fn project(&self, mode: Delegation) -> InvocationResult<Option<KObj>> {
        Ok(self.0.views.get(mode).map(|ns| Arc::new(Self(ns.clone())) as KObj))
    }
}

#[async_trait]
impl KernelObject for DirectoryLocation {
    fn as_any(&self) -> &dyn core::any::Any { self }

    fn object_type(&self) -> ObjectType { ObjectType::Directory }

    fn type_name(&self) -> &'static str { "Namespace directory" }

    async fn invoke(&self, op: Invocation, authority: HandleAuthority, ctx: InvokeContext<'_>) -> InvocationResult<usize> {
        let rights = authority.rights;
        let descendants = authority.descendant_rights;

        let required = op.required_rights();
        rights.err_if_no(required)?;
        let process = current_process().ok_or(InvocationError::InvalidHandle)?;
        let node = self.0.edge().node.as_ref();
        let held = Authority::new(rights, descendants);
        let backing = match node {
            Node::Backing { dir, .. } => Some(dir),
            _ => None,
        };

        match op {
            Invocation::Directory(DirectoryOp::ExportTree { rights, descendant_rights }) => {
                let cap = DirectoryCap { location: self.0.clone(), held };
                let grant = cap.export_tree(Authority::new(rights, descendant_rights)).await?;
                Ok(process.handles.write().insert_entry(BackingGrant(grant).into_entry_with(authority.delegation)).0)
            },
            Invocation::File(FileOp::Stat { stat_ptr }) => {
                if let Some(dir) = backing {
                    let stat = dir.stat(held).await?;
                    unsafe { ctx.write_buffer(stat_ptr, &encode_file_stat(&stat))? };
                    return Ok(0);
                }
                let mut stat = FileStat::zeroed();
                stat.object_type = ObjectType::Directory as u32;
                stat.mode = 0o40555;
                stat.inode = Arc::as_ptr(&self.0.edge().node) as u64;
                stat.nlink = 1;
                unsafe { ctx.write_buffer(stat_ptr, &encode_file_stat(&stat))? };
                Ok(0)
            },
            Invocation::File(FileOp::FilesystemStat { stat_ptr }) => {
                if let Some(dir) = backing {
                    let stat = dir.fs_stats().await?;
                    unsafe { ctx.write_buffer(stat_ptr, &encode_fs_stat(&stat))? };
                    return Ok(0);
                }
                let mut stat = FsStats::zeroed();
                stat.filesystem_kind = FilesystemKind::Unknown;
                stat.flags = FilesystemFlags::READ_ONLY;
                unsafe { ctx.write_buffer(stat_ptr, &encode_fs_stat(&stat))? };
                Ok(0)
            }
            Invocation::Directory(DirectoryOp::List { offset, sink, request_id }) => {
                let entries = match node {
                    Node::Synthetic { children, .. } => children
                        .iter()
                        .skip(offset)
                        .map(|(name, edge)| {
                            let kind = match edge.node.object_type() {
                                ObjectType::Directory => DirEntryType::Directory,
                                ObjectType::File => DirEntryType::File,
                                _ => DirEntryType::Object,
                            };
                            (name.clone(), kind)
                        })
                        .collect(),
                    Node::Backing { dir, .. } => return start_backing_list(sink, request_id, dir.clone(), held, offset).await,
                    _ => return Err(InvocationError::UnsupportedOperation),
                };
                start_directory_list(sink, request_id, entries)
            },
            Invocation::Directory(DirectoryOp::OpenBeneath { path_ptr, path_len, rights: requested, descendant_rights }) => {
                let path = copy_path(path_ptr, path_len, ctx)?;
                let cap = DirectoryCap { location: self.0.clone(), held: Authority::new(rights, descendants) };
                let opened = cap
                    .open_beneath(RelativePath::new(&path)?, OpenRequest::exact(None, Authority::new(requested, descendant_rights)))
                    .await?;
                Ok(process.handles.write().insert_entry(opened_entry(opened, authority.delegation)?).0)
            },
            Invocation::Directory(DirectoryOp::Lookup { name, name_len }) => {
                let name = unsafe { Filename::from_buffer(ctx, name, name_len)? };
                validate_child_name(&name.name)?;
                let cap = DirectoryCap { location: self.0.clone(), held: Authority::new(rights, descendants) };
                let opened = cap.open_beneath(RelativePath::new(&name.name)?, OpenRequest::exact(None, Authority::new(NONE, NONE))).await?;
                Ok(process.handles.write().insert_entry(opened_entry(opened, authority.delegation)?).0)
            },
            Invocation::Directory(DirectoryOp::CreateFile { name, name_len } | DirectoryOp::CreateDir { name, name_len }) => {
                let dir = backing.ok_or(InvocationError::AccessDenied)?;
                let filename = unsafe { Filename::from_buffer(ctx, name, name_len)? };
                let name = Name::new(&filename.name)?;
                let kind = if matches!(op, Invocation::Directory(DirectoryOp::CreateDir { .. })) {
                    CreateKind::Directory
                } else {
                    CreateKind::File
                };
                let opened = dir.create(name, held, kind, process.credentials.user(), CommitAt::HeldDirectory).await?;
                let child = finish_child(self.0.clone(), name.as_str(), opened)?;
                Ok(process.handles.write().insert_entry(opened_entry(child, authority.delegation)?).0)
            },
            Invocation::Directory(DirectoryOp::Unlink { name, name_len } | DirectoryOp::RemoveDir { name, name_len }) => {
                let dir = backing.ok_or(InvocationError::AccessDenied)?;
                let filename = unsafe { Filename::from_buffer(ctx, name, name_len)? };
                let kind = if matches!(op, Invocation::Directory(DirectoryOp::RemoveDir { .. })) {
                    RemoveKind::Directory
                } else {
                    RemoveKind::File
                };
                dir.unlink(Name::new(&filename.name)?, held, kind, CommitAt::HeldDirectory).await?;
                Ok(0)
            },
            Invocation::Directory(DirectoryOp::Rename { name, name_len, destination_parent, destination_name, destination_name_len }) => {
                let dir = backing.ok_or(InvocationError::AccessDenied)?;
                let source = unsafe { Filename::from_buffer(ctx, name, name_len)? };
                let name = unsafe { Filename::from_buffer(ctx, destination_name, destination_name_len)? };
                let (target, target_rights) = {
                    let handles = process.handles.read();
                    let entry = handles.resolve_entry(destination_parent, R::CREATE)?;
                    (entry.object.clone(), Authority::new(entry.authority.rights, entry.authority.descendant_rights))
                };
                let target = target.as_any().downcast_ref::<Self>().ok_or(InvocationError::CrossDeviceLink)?;
                if !self.0.same_binding(&target.0) {
                    return Err(InvocationError::CrossDeviceLink);
                }
                let Node::Backing { dir: destination, .. } = target.0.edge().node.as_ref() else {
                    return Err(InvocationError::AccessDenied);
                };
                dir.rename(
                    Name::new(&source.name)?,
                    held,
                    destination.as_ref(),
                    Name::new(&name.name)?,
                    target_rights,
                    false,
                    CommitAt::HeldDirectory,
                )
                .await?;
                Ok(0)
            },
            Invocation::Directory(DirectoryOp::ViewPath { buffer_ptr, buffer_len }) => {
                let namespace = NamespaceCap { namespace: self.0.namespace.clone(), held: Authority::new(SYNTHETIC_OPS, ALL) };
                let path = namespace.view_path(&DirectoryCap { location: self.0.clone(), held }).await?;
                let bytes = path.0.as_bytes();
                if bytes.len() > buffer_len {
                    return Err(InvocationError::BufferFull);
                }
                unsafe { ctx.write_buffer(buffer_ptr, bytes)? };
                Ok(bytes.len())
            },
            Invocation::File(FileOp::SetTimes { accessed_time_s, accessed_time_ns, modified_time_s, modified_time_ns }) => {
                let dir = backing.ok_or(InvocationError::UnsupportedOperation)?;
                let change = FileMetadataChange::Times {
                    accessed: TimeSet::from_wire(accessed_time_s, accessed_time_ns)?,
                    modified: TimeSet::from_wire(modified_time_s, modified_time_ns)?,
                };
                dir.change_metadata(held, change).await?;
                Ok(0)
            },
            _ => Err(InvocationError::UnsupportedOperation),
        }
    }

    fn project(&self, mode: Delegation) -> InvocationResult<Option<KObj>> {
        Ok(self.0.projected(mode)?.map(|loc| Arc::new(Self(loc)) as KObj))
    }
}
