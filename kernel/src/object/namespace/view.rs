use core::sync::atomic::{AtomicUsize, Ordering};

use alloc::boxed::Box;
use alloc::collections::btree_map::{BTreeMap, Entry};
use alloc::string::String;
use alloc::sync::Arc;
use async_trait::async_trait;
use vespertine_abi::{AccessRights, DirEntryType, DirectoryOp, Invocation, ObjectType, UserID};
use vespertine_common::path::{Component, Components};

use crate::object::fs::directory::{Filename, start_directory_list, validate_child_name};
use crate::object::help::RightsWrapper;
use crate::object::invoke::{InvocationError, InvokeContext};
use crate::object::obj::{KernelDirectory, KernelObject};
use crate::object::volume::VolumeIdentity;
use crate::process::current_process;

use super::{NAMESPACE_PATH_LOCK, PATH_MAX, copy_path};

static NEXT_VIEW_ID: AtomicUsize = AtomicUsize::new(1);
const SYNTHETIC_RIGHTS: AccessRights = AccessRights::TRAVERSE.union(AccessRights::LIST);
const MAX_BINDING_DEPTH: usize = 64;

#[derive(Debug)]
pub struct NamespaceView {
    root: Arc<ViewDir>,
}

// each entry inside the namespace can either link to a 'real' thing
// or it can be a synthetic directory
// this is needed bc we might want to have a 'real' file mounted inside a synthetic directory
// like when we want to edit a file under, say, /System, so we can have the real path rather than 
// mounting it at /Work
#[derive(Debug)]
enum ViewEntry {
    Directory(Arc<SyntheticDir>),
    Subtree {
        backing: SubtreeGrant,
        ceiling: AccessRights,
        binding_id: usize,
    },
    Object {
        object: Arc<dyn KernelObject>,
        ceiling: AccessRights,
    },
}

#[derive(Debug, Default)]
struct SyntheticDir {
    entries: BTreeMap<Box<str>, ViewEntry>,
}

#[derive(Debug, Clone)]
enum DirectoryNode {
    Synthetic(Arc<SyntheticDir>),
    Backing(SubtreeGrant),
}

#[derive(Debug, Clone)]
enum ParentEdge {
    Virtual(Arc<ViewDir>),
    Physical(Arc<ViewDir>),
}

#[derive(Debug, Clone)]
struct ViewDir {
    view_id: usize,
    node: DirectoryNode,
    ceiling: AccessRights,
    parent: Option<ParentEdge>,
    binding_id: Option<usize>,
}

pub enum Binding {
    Subtree {
        backing: SubtreeGrant,
        ceiling: AccessRights,
    },
    Object {
        object: Arc<dyn KernelObject>,
        ceiling: AccessRights,
    }
}

#[derive(Default)]
struct BuildDir {
    entries: BTreeMap<Box<str>, BuildEntry>,
}

enum BuildEntry {
    Directory(BuildDir),
    Binding(Binding),
}

impl BuildDir {
    fn insert(&mut self, path: &str, binding: Binding) -> Result<(), InvocationError> {
        if path.len() > PATH_MAX { return Err(InvocationError::NameTooLong) };
        let relative = path.strip_prefix('/').ok_or(InvocationError::InvalidArgument)?;

        for (depth, name) in relative.split('/').enumerate() {
            if depth >= MAX_BINDING_DEPTH {
                return Err(InvocationError::NameTooLong);
            }
            validate_child_name(name)?;
        }

        let mut parts = relative.split('/').peekable();
        let mut directory = self;

        while let Some(name) = parts.next() {
            if parts.peek().is_none() {
                return match directory.entries.entry(Box::from(name)) {
                    Entry::Vacant(slot) => {
                        slot.insert(BuildEntry::Binding(binding));
                        Ok(())
                    },
                    Entry::Occupied(_) => Err(InvocationError::InvalidArgument),
                };
            }

            let entry = directory.entries.entry(Box::from(name))
                .or_insert_with(|| BuildEntry::Directory(BuildDir::default()));

            directory = match entry {
                BuildEntry::Directory(child) => child,
                BuildEntry::Binding(_) => return Err(InvocationError::InvalidArgument),
            }
        }

        Err(InvocationError::InvalidArgument)
    }

    fn freeze(self, next_binding_id: &mut usize) -> Arc<SyntheticDir> {
        let mut entries = BTreeMap::new();

        for (name, entry) in self.entries {
            let entry = match entry {
                BuildEntry::Directory(child) => {
                    ViewEntry::Directory(child.freeze(next_binding_id))
                },
                BuildEntry::Binding(Binding::Subtree { backing, ceiling }) => {
                    let binding_id = *next_binding_id;
                    *next_binding_id += 1;
                    ViewEntry::Subtree { backing, ceiling, binding_id }
                },
                BuildEntry::Binding(Binding::Object { object, ceiling }) => {
                    ViewEntry::Object { object, ceiling }
                },
            };

            entries.insert(name, entry);
        }
        Arc::new(SyntheticDir { entries })
    }
}

impl NamespaceView {
    pub fn from_bindings<'a>(bindings: impl IntoIterator<Item = (&'a str, Binding)>) -> Result<Arc<Self>, InvocationError> {
        let mut builder = BuildDir::default();

        for (path, binding) in bindings {
            match &binding {
                Binding::Subtree { backing, .. } => {
                    if backing.directory.as_directory().is_none() {
                        return Err(InvocationError::NotDirectory);
                    }
                },
                Binding::Object { object, .. } => {
                    if object.object_type() == ObjectType::Directory || object.as_directory().is_some() {
                        return Err(InvocationError::IsDirectory);
                    }
                },
            }
            builder.insert(path, binding)?;
        }

        let mut next_binding_id = 0;
        let tree = builder.freeze(&mut next_binding_id);
        let view_id = NEXT_VIEW_ID.fetch_add(1, Ordering::Relaxed);

        Ok(Arc::new(Self { 
            root: Arc::new(ViewDir { 
                view_id, 
                node: DirectoryNode::Synthetic(tree), 
                ceiling: SYNTHETIC_RIGHTS, 
                parent: None, 
                binding_id: None, 
            }) 
        }))
    }

    async fn walk_locked(&self, start: Arc<ViewDir>, path: &str, user: UserID) -> Result<ViewTarget, InvocationError> {
        let mut target = ViewTarget::Directory(start);
        for component in Components::new(path) {
            if matches!(component, Component::Root) { continue };
            let ViewTarget::Directory(directory) = &target else {
                return Err(InvocationError::NotDirectory);
            };

            directory.available_rights(user).err_if_no(AccessRights::TRAVERSE)?;
            target = match component {
                Component::Current => ViewTarget::Directory(directory.clone()),
                Component::Parent => {
                    ViewTarget::Directory(
                        directory.parent_location().unwrap_or_else(|| directory.clone()),
                    )
                },
                Component::Normal(name) => directory.lookup_visible(name).await?,
                Component::Root => unreachable!(),
            };
        }

        if path.ends_with('/') && !matches!(target, ViewTarget::Directory(_)) {
            return Err(InvocationError::NotDirectory);
        }

        Ok(target)
    }

    async fn validate_start_locked(&self, start: &ViewDir, user: UserID) -> Result<(), InvocationError> {
        if start.view_id != self.root.view_id {
            return Err(InvocationError::AccessDenied);
        }
        start.available_rights(user).err_if_no(AccessRights::TRAVERSE)?;

        let root = start.checked_root_locked().await?;
        match (&root.node, &self.root.node) {
            (DirectoryNode::Synthetic(actual), DirectoryNode::Synthetic(expected))
                if Arc::ptr_eq(actual, expected) => Ok(()),
            _ => Err(InvocationError::AccessDenied),
        }
    }

    pub(crate) async fn validate_spawn_cwd(&self, cwd: &dyn KernelObject, user: UserID) -> Result<(), InvocationError> {
        let cwd = cwd.as_any()
            .downcast_ref::<ViewDir>()
            .ok_or(InvocationError::InvalidArgument)?;

        let _paths = NAMESPACE_PATH_LOCK.lock().await;
        self.validate_start_locked(cwd, user).await?;

        let mut parent = cwd.parent_location();
        while let Some(directory) = parent {
            directory.available_rights(user).err_if_no(AccessRights::TRAVERSE)?;
            parent = directory.parent_location();
        }

        Ok(())
    }


    pub(crate) async fn export_subtree(&self, path: &str, requested: AccessRights, user: UserID, volume: &Arc<VolumeIdentity>) -> Result<SubtreeGrant, InvocationError> {
        let relative = path.strip_prefix('/')
            .ok_or(InvocationError::InvalidArgument)?;
        for name in relative.split('/') {
            validate_child_name(name)?;
        }

        let _paths = NAMESPACE_PATH_LOCK.lock().await;
        let target = self.walk_locked(self.root.clone(), path, user).await?;
        let ViewTarget::Directory(location) = target else {
            return Err(InvocationError::NotDirectory);
        };

        location.available_rights(user).err_if_no(AccessRights::TRAVERSE)?;
        location.ceiling.err_if_no(requested)?;

        let DirectoryNode::Backing(grant) = &location.node else {
            return Err(InvocationError::InvalidArgument);
        };
        if !Arc::ptr_eq(&grant.volume, volume) {
            return Err(InvocationError::AccessDenied);
        }

        Ok(grant.clone())
    }
}

#[derive(Debug)] 
enum ViewTarget {
    Directory(Arc<ViewDir>),
    Object {
        object: Arc<dyn KernelObject>,
        ceiling: AccessRights,
    }
}

impl ViewDir {
    fn lookup_synthetic(self: &Arc<Self>, name: &str) -> Result<ViewTarget, InvocationError> {
        validate_child_name(name)?;
        let DirectoryNode::Synthetic(directory) = &self.node else { return Err(InvocationError::InvalidArgument) };
        let entry = directory.entries.get(name).ok_or(InvocationError::PathNotFound)?;

        let (node, ceiling, binding_id) = match entry {
            ViewEntry::Directory(child) => (
                DirectoryNode::Synthetic(child.clone()),
                SYNTHETIC_RIGHTS,
                None,
            ),
            ViewEntry::Subtree { backing, ceiling, binding_id } => (
                DirectoryNode::Backing(backing.clone()),
                *ceiling,
                Some(*binding_id),
            ),
            ViewEntry::Object { object, ceiling } => {
                return Ok(ViewTarget::Object { object: object.clone(), ceiling: *ceiling });
            }
        };

        Ok(ViewTarget::Directory(Arc::new(Self {
            view_id: self.view_id,
            node,
            ceiling,
            parent: Some(ParentEdge::Virtual(self.clone())),
            binding_id,
        })))
    }

    fn physical_child(self: &Arc<Self>, directory: Arc<dyn KernelObject>) -> Result<Arc<Self>, InvocationError> {
        let DirectoryNode::Backing(parent) = &self.node else { return Err(InvocationError::NotDirectory) };
        Ok(Arc::new(Self {
            view_id: self.view_id,
            node: DirectoryNode::Backing(parent.child(directory)),
            ceiling: self.ceiling,
            parent: Some(ParentEdge::Physical(self.clone())),
            binding_id: self.binding_id,
        }))
    }

    fn backing_object(&self) -> Result<&Arc<dyn KernelObject>, InvocationError> {
        match &self.node {
            DirectoryNode::Backing(grant) => Ok(&grant.directory),
            DirectoryNode::Synthetic(_) => Err(InvocationError::AccessDenied),
        }
    }

    fn available_rights(&self, user: UserID) -> AccessRights {
        match &self.node {
            DirectoryNode::Synthetic(_) => self.ceiling,
            DirectoryNode::Backing(grant) => {
                self.ceiling & object_rights(grant.directory.as_ref(), user)
            },
        }
    }

    async fn lookup_visible(self: &Arc<Self>, name: &str) -> Result<ViewTarget, InvocationError> {
        let DirectoryNode::Backing(backing) = &self.node else {
            return self.lookup_synthetic(name);
        };
        validate_child_name(name)?;
        let directory = backing.directory.as_directory().ok_or(InvocationError::NotDirectory)?;
        let child = directory.lookup_child(name).await?;
        if child.object_type() == ObjectType::Directory {
            Ok(ViewTarget::Directory(self.physical_child(child)?))
        } else {
            Ok(ViewTarget::Object { object: child, ceiling: self.ceiling })
        }
    }

    async fn checked_root_locked(&self) -> Result<&Self, InvocationError> {
        let mut current = self;
        loop {
            match &current.parent {
                Some(ParentEdge::Virtual(parent)) => current = parent.as_ref(),
                Some(ParentEdge::Physical(parent)) => {
                    current.backing_dir()?
                        .validate_parent(parent.backing_object()?.as_ref())
                        .await?;
                    current = parent.as_ref();
                },
                None => return Ok(current),
            }
        }
    }

    fn backing_dir(&self) -> Result<&dyn KernelDirectory, InvocationError> {
        self.backing_object()?.as_directory().ok_or(InvocationError::NotDirectory)
    }

    fn parent_location(&self) -> Option<Arc<Self>> {
        match &self.parent {
            Some(ParentEdge::Virtual(parent) | ParentEdge::Physical(parent)) => {
                Some(parent.clone())
            },
            None => None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct SubtreeGrant {
    volume: Arc<VolumeIdentity>,
    directory: Arc<dyn KernelObject>,
}

impl SubtreeGrant {
    pub(crate) fn new(
        volume: Arc<VolumeIdentity>,
        directory: Arc<dyn KernelObject>,
    ) -> Self {
        Self { volume, directory }
    }

    fn child(&self, directory: Arc<dyn KernelObject>) -> Self {
        Self {
            volume: self.volume.clone(),
            directory,
        }
    }
}

#[async_trait]
impl KernelObject for SubtreeGrant {
    fn type_name(&self) -> &'static str { "Subtree Grant" }

    fn as_any(&self) -> &dyn core::any::Any { self }

    async fn invoke(
        &self,
        _invocation: Invocation,
        _calling_rights: AccessRights,
        _ctx: InvokeContext<'_>,
    ) -> Result<usize, InvocationError> {
        Err(InvocationError::UnsupportedOperation)
    }
}

#[async_trait]
impl KernelObject for NamespaceView {
    fn type_name(&self) -> &'static str { "Namespace" }

    fn as_any(&self) -> &dyn core::any::Any { self }

    async fn invoke(&self, invocation: Invocation, calling_rights: AccessRights, ctx: InvokeContext<'_>) -> Result<usize, InvocationError> {
        match invocation {
            Invocation::Directory(DirectoryOp::Resolve { start, path_ptr, path_len, rights }) => {
                calling_rights.err_if_no(AccessRights::TRAVERSE)?;
                let path = copy_path(path_ptr, path_len, ctx)?;
                if path.is_empty() { return Err(InvocationError::InvalidArgument) };
                let process = current_process().ok_or(InvocationError::InvalidHandle)?;
                let user = process.credentials.user();
                let target = {
                    let _paths = NAMESPACE_PATH_LOCK.lock().await;

                    let start = if path.starts_with('/') {
                        self.root.clone()
                    } else {
                        let object = {
                            let handles = process.handles.read();
                            handles.resolve(start, AccessRights::TRAVERSE)?
                        };

                        let location = object.as_any()
                            .downcast_ref::<ViewDir>()
                            .ok_or(InvocationError::InvalidArgument)?;

                        self.validate_start_locked(location, user).await?;

                        if location.parent.is_none() {
                            self.root.clone()
                        } else {
                            Arc::new(location.clone())
                        }
                    };

                    let target = self.walk_locked(start, &path, user).await?;
                    target.available_rights(user).err_if_no(rights)?;
                    target
                };

                let handle = process.handles.write().insert(target.into_object(), rights);
                Ok(handle.0)
            },
            _ => Err(InvocationError::UnsupportedOperation),
        }
    }
}

#[async_trait]
impl KernelObject for ViewDir {
    fn type_name(&self) -> &'static str { "Directory" }

    fn object_type(&self) -> ObjectType { ObjectType::Directory }

    fn as_any(&self) -> &dyn core::any::Any { self }

    async fn invoke(
        &self, invocation: Invocation, calling_rights: AccessRights, ctx: InvokeContext<'_>,
    ) -> Result<usize, InvocationError> {
        let required = invocation.required_rights();
        let Invocation::Directory(op) = invocation else {
            return Err(InvocationError::UnsupportedOperation);
        };
        let process = current_process().ok_or(InvocationError::InvalidHandle)?;
        let user = process.credentials.user();

        let _paths = NAMESPACE_PATH_LOCK.lock().await;
        let rights = calling_rights & self.available_rights(user);
        rights.err_if_no(required)?;
        self.checked_root_locked().await?;

        match op {
            DirectoryOp::Lookup { name, name_len } => {
                let name = unsafe { Filename::from_buffer(ctx, name, name_len)? };
                let parent = Arc::new(self.clone());
                let target = match name.name.as_ref() {
                    "." => ViewTarget::Directory(parent),
                    ".." => return Err(InvocationError::UnsupportedOperation),
                    child => parent.lookup_visible(child).await?,
                };

                let result_rights = rights & target.available_rights(user);
                Ok(process.handles.write().insert(target.into_object(), result_rights).0)
            },
            DirectoryOp::List { offset, sink, request_id } => {
                match &self.node {
                    DirectoryNode::Synthetic(directory) => {
                        let entries = directory.entries.iter().skip(offset).map(|(name, entry)| {
                            let kind = match entry {
                                ViewEntry::Directory(_) | ViewEntry::Subtree { .. } => DirEntryType::Directory,
                                ViewEntry::Object { object, .. } if object.object_type() == ObjectType::File => {
                                    DirEntryType::File
                                },
                                ViewEntry::Object { .. } => DirEntryType::Object,
                            };
                            (String::from(name.as_ref()), kind)
                        }).collect();
                        start_directory_list(sink, request_id, entries)
                    },
                    DirectoryNode::Backing(backing) => {
                        backing.directory.invoke(
                            Invocation::Directory(DirectoryOp::List { offset, sink, request_id }),
                            rights,
                            ctx,
                        ).await
                    },
                }
            },
            DirectoryOp::CreateFile { name, name_len } => {
                let name = unsafe { Filename::from_buffer(ctx, name, name_len)? };
                let file = self.backing_dir()?.create_child_file(&name.name, user).await?;

                // CREATE includes opening the new file within the binding's ceiling.
                let mut result_rights = self.ceiling & object_rights(file.as_ref(), user);
                if !rights.contains(AccessRights::MUTATE) {
                    result_rights = result_rights.difference(AccessRights::MUTATE);
                }
                Ok(process.handles.write().insert(file, result_rights).0)
            },
            DirectoryOp::CreateDir { name, name_len } => {
                let name = unsafe { Filename::from_buffer(ctx, name, name_len)? };
                let backing = self.backing_dir()?.create_child_dir(&name.name, user).await?;
                let child = Arc::new(self.clone()).physical_child(backing)?;
                let result_rights = rights & child.available_rights(user);
                Ok(process.handles.write().insert(child, result_rights).0)
            },
            DirectoryOp::Unlink { name, name_len } => {
                let name = unsafe { Filename::from_buffer(ctx, name, name_len)? };
                self.backing_dir()?.unlink_child(&name.name).await?;
                Ok(0)
            },
            DirectoryOp::RemoveDir { name, name_len } => {
                let name = unsafe { Filename::from_buffer(ctx, name, name_len)? };
                self.backing_dir()?.remove_child_dir(&name.name).await?;
                Ok(0)
            },
            DirectoryOp::Rename {
                name, name_len, destination_parent, destination_name, destination_name_len,
            } => {
                let source = unsafe { Filename::from_buffer(ctx, name, name_len)? };
                let target = unsafe {
                    Filename::from_buffer(ctx, destination_name, destination_name_len)?
                };

                let (object, held) = {
                    let handles = process.handles.read();
                    let entry = handles.resolve_entry(destination_parent, AccessRights::CREATE)?;
                    (entry.object.clone(), entry.rights)
                };
                let destination = object.as_any()
                    .downcast_ref::<ViewDir>()
                    .ok_or(InvocationError::CrossDeviceLink)?;
                let destination_rights = held & destination.available_rights(user);
                destination_rights.err_if_no(AccessRights::CREATE)?;
                destination.checked_root_locked().await?;

                if self.view_id != destination.view_id
                    || self.binding_id.is_none()
                    || self.binding_id != destination.binding_id
                {
                    return Err(InvocationError::CrossDeviceLink);
                }

                self.backing_dir()?.rename_child(
                    &source.name,
                    destination.backing_object()?.as_ref(),
                    &target.name,
                    destination_rights,
                ).await?;
                Ok(0)
            },
            _ => Err(InvocationError::UnsupportedOperation),
        }
    }
}

fn object_rights(object: &dyn KernelObject, user: UserID) -> AccessRights {
    object.permissions()
        .map(|permissions| permissions.permitted_handle_rights_for(user))
        .unwrap_or_else(AccessRights::all)
}

impl ViewTarget {
    fn available_rights(&self, user: UserID) -> AccessRights {
        match self {
            Self::Directory(location) => location.available_rights(user),
            Self::Object { object, ceiling } => {
                *ceiling & object_rights(object.as_ref(), user)
            },
        }
    }

    fn into_object(self) -> Arc<dyn KernelObject> {
        match self {
            Self::Directory(location) => location,
            Self::Object { object, .. } => object,
        }
    }
}

#[cfg(feature = "diagnostics")]
pub(super) async fn test_ext2_bindings() -> Result<(), InvocationError> {
    use alloc::vec::Vec;

    use vespertine_abi::{FileOp, HandleID, NAMESPACE_BINDING_SUBTREE, ProcManOp};

    use crate::object::vfs::{
        kernel_close, kernel_invoke, kernel_register_obj, kernel_root_location, write_all_to_object,
    };
    use crate::process::procman::ProcessManager;

    async fn resolve(
        view: HandleID, start: HandleID, path: &str, rights: AccessRights,
    ) -> Result<HandleID, InvocationError> {
        kernel_invoke(
            view,
            Invocation::Directory(DirectoryOp::Resolve {
                start,
                path_ptr: path.as_ptr() as usize,
                path_len: path.len(),
                rights,
            }),
            InvokeContext::kernel(),
        ).await.map(HandleID)
    }

    const FIXTURE: &str = ".namespace-ext2-test";
    const PAYLOAD: &[u8] = b"ext2 binding";

    let user = current_process().ok_or(InvocationError::InvalidHandle)?.credentials.user();
    let root_object = kernel_root_location().directory();
    let root = root_object.as_directory().ok_or(InvocationError::NotDirectory)?;
    let fixture_object = root.create_child_dir(FIXTURE, user).await?;
    let fixture = fixture_object.as_directory().ok_or(InvocationError::NotDirectory)?;

    let work_object = fixture.create_child_dir("work", user).await?;
    let reference_object = fixture.create_child_dir("reference", user).await?;
    let work = work_object.as_directory().ok_or(InvocationError::NotDirectory)?;
    let reference = reference_object.as_directory().ok_or(InvocationError::NotDirectory)?;
    let projects_object = work.create_child_dir("projects", user).await?;
    let projects = projects_object.as_directory().ok_or(InvocationError::NotDirectory)?;
    projects.create_child_dir("vespertine", user).await?;
    let moved_to = work.create_child_dir("moved", user).await?;

    let file = work.create_child_file("somefile", user).await?;
    write_all_to_object(file.as_ref(), AccessRights::WRITE, PAYLOAD).await?;
    drop(file);
    reference.create_child_file("somefile", user).await?;

    let read_only = AccessRights::TRAVERSE | AccessRights::LIST | AccessRights::READ;
    let writable = read_only | AccessRights::WRITE | AccessRights::CREATE | AccessRights::REMOVE;
    let fixture_volume = VolumeIdentity::new();

    let work_grant = kernel_register_obj(
        Arc::new(SubtreeGrant::new(fixture_volume.clone(), work_object.clone())),
        writable,
    );
    let reference_grant = kernel_register_obj(
        Arc::new(SubtreeGrant::new(fixture_volume, reference_object.clone())),
        read_only,
    );
    let manager = kernel_register_obj(Arc::new(ProcessManager {}), AccessRights::CREATE);

    let mut bindings = Vec::new();
    for (path, source, ceiling) in [
        ("/Work", work_grant, writable),
        ("/Reference", reference_grant, read_only),
    ] {
        bindings.extend_from_slice(&(source.0 as u64).to_le_bytes());
        bindings.push(NAMESPACE_BINDING_SUBTREE);
        bindings.push(ceiling.0);
        bindings.extend_from_slice(&(path.len() as u16).to_le_bytes());
        bindings.extend_from_slice(path.as_bytes());
    }
    let ctx = InvokeContext::kernel();
    let create_view = || {
        kernel_invoke(
            manager,
            Invocation::ProcessManager(ProcManOp::CreateNamespace {
                bindings_ptr: bindings.as_ptr() as usize,
                bindings_len: bindings.len(),
            }),
            ctx,
        )
    };
    let view = HandleID(create_view().await?);
    #[cfg(feature = "host-diagnostics")]
    let spawn_view = HandleID(create_view().await?);
    kernel_close(work_grant)?;
    kernel_close(reference_grant)?;

    let traverse = AccessRights::TRAVERSE;
    let cwd_path = "/Work/projects/vespertine";
    let cwd = resolve(view, HandleID(0), cwd_path, traverse).await?;
    #[cfg(feature = "host-diagnostics")]
    {
        let spawn_cwd = resolve(spawn_view, HandleID(0), cwd_path, traverse).await?;
        test_private_spawn(manager, spawn_view, spawn_cwd, cwd, PAYLOAD).await?;
    }
    kernel_close(manager)?;

    let bound = resolve(view, cwd, "../../somefile", AccessRights::READ | AccessRights::WRITE).await?;
    let mut bytes = [0; PAYLOAD.len()];
    let count = kernel_invoke(
        bound,
        Invocation::File(FileOp::Read { offset: 0, buffer_ptr: bytes.as_mut_ptr() as usize, len: bytes.len() }),
        ctx,
    ).await?;
    assert_eq!(count, PAYLOAD.len());
    assert_eq!(&bytes[..], PAYLOAD);
    kernel_close(bound)?;

    let reference_file = resolve(view, cwd, "../../../../Reference/somefile", AccessRights::READ).await?;
    kernel_close(reference_file)?;
    assert_eq!(
        resolve(view, cwd, "/Reference/somefile", AccessRights::WRITE).await,
        Err(InvocationError::AccessDenied),
    );

    let from = resolve(view, cwd, "/Work/projects", AccessRights::REMOVE).await?;
    let to = resolve(view, cwd, "/Work/moved", AccessRights::CREATE).await?;
    let name = "vespertine";
    kernel_invoke(
        from,
        Invocation::Directory(DirectoryOp::Rename {
            name: name.as_ptr() as usize,
            name_len: name.len(),
            destination_parent: to,
            destination_name: name.as_ptr() as usize,
            destination_name_len: name.len(),
        }),
        ctx,
    ).await?;
    kernel_close(from)?;

    assert_eq!(resolve(view, cwd, ".", traverse).await, Err(InvocationError::PathNotFound));
    let fresh = resolve(view, cwd, "/Work/moved/vespertine", traverse).await?;
    kernel_close(fresh)?;

    let name = "created";
    let create_file = || Invocation::Directory(DirectoryOp::CreateFile {
        name: name.as_ptr() as usize,
        name_len: name.len(),
    });
    let reference_handle = resolve(view, cwd, "/Reference", traverse).await?;
    assert_eq!(
        kernel_invoke(reference_handle, create_file(), ctx).await,
        Err(InvocationError::AccessDenied),
    );
    kernel_close(reference_handle)?;

    let created = HandleID(kernel_invoke(to, create_file(), ctx).await?);
    kernel_close(to)?;
    let count = kernel_invoke(
        created,
        Invocation::File(FileOp::Write {
            offset: 0,
            buffer_ptr: PAYLOAD.as_ptr() as usize,
            len: PAYLOAD.len(),
        }),
        ctx,
    ).await?;
    assert_eq!(count, PAYLOAD.len());
    kernel_close(created)?;

    let parent = resolve(view, cwd, "/Work/moved", AccessRights::REMOVE).await?;
    kernel_invoke(
        parent,
        Invocation::Directory(DirectoryOp::Unlink { name: name.as_ptr() as usize, name_len: name.len() }),
        ctx,
    ).await?;
    kernel_close(parent)?;
    kernel_close(cwd)?;
    kernel_close(view)?;

    let moved = moved_to.as_directory().ok_or(InvocationError::NotDirectory)?;
    moved.remove_child_dir("vespertine").await?;
    work.remove_child_dir("moved").await?;
    work.remove_child_dir("projects").await?;
    work.unlink_child("somefile").await?;
    reference.unlink_child("somefile").await?;
    fixture.remove_child_dir("work").await?;
    fixture.remove_child_dir("reference").await?;
    root.remove_child_dir(FIXTURE).await?;

    Ok(())
}


#[cfg(feature = "host-diagnostics")]
async fn test_private_spawn(
    manager: vespertine_abi::HandleID,
    view: vespertine_abi::HandleID,
    cwd: vespertine_abi::HandleID,
    other_cwd: vespertine_abi::HandleID,
    payload: &[u8],
) -> Result<(), InvocationError> {
    use vespertine_abi::packet::{
        END, FrameHeader, HEADER_LEN, KIND_BYTES, START, START_PREFIX_LEN, StartPrefix,
    };
    use vespertine_abi::{
        FileOp, HandleID, ProcInfo, ProcManOp, ProcOp, Signal, SocketOp, SpawnCredentials, WaitOp,
    };

    use crate::object::ipc::pipeline::PacketPipeEnd;
    use crate::object::vfs::{kernel_close, kernel_invoke, kernel_register_obj, kernel_walk};

    let ctx = InvokeContext::kernel();
    let executable = kernel_walk(
        "/Programs/vtest.app/bin/vtest",
        HandleID(0),
        AccessRights::READ | AccessRights::EXECUTE,
        ctx,
    ).await?;
    let (source_end, sink_end) = PacketPipeEnd::new_pair()?;
    let output = kernel_register_obj(source_end, AccessRights::READ);
    let sink = kernel_register_obj(sink_end, AccessRights::WRITE);

    let child_user = UserID(1000);
    let name = "vtest-private-spawn";
    let args = b"vtest\0namespace-spawn-child\0";
    let spawn = |cwd_handle, root_rights, cwd_rights| {
        kernel_invoke(
            manager,
            Invocation::ProcessManager(ProcManOp::Spawn {
                name_ptr: name.as_ptr() as usize,
                name_len: name.len(),
                exec_handle: executable,
                root_handle: view,
                root_rights,
                cwd_handle,
                cwd_rights,
                source: HandleID(usize::MAX),
                sink,
                credentials: SpawnCredentials::User { user: child_user },
                capabilities_ptr: 0,
                capabilities_len: 0,
                args_buffer_ptr: args.as_ptr() as usize,
                args_buffer_len: args.len(),
                env_buffer_ptr: 0,
                env_buffer_len: 0,
                start_suspended: true,
            }),
            ctx,
        )
    };

    let traverse = AccessRights::TRAVERSE;
    let no_rights = AccessRights::new();
    assert_eq!(spawn(other_cwd, traverse, traverse).await, Err(InvocationError::AccessDenied));
    assert_eq!(spawn(cwd, no_rights, traverse).await, Err(InvocationError::AccessDenied));
    assert_eq!(spawn(cwd, traverse, no_rights).await, Err(InvocationError::AccessDenied));
    assert_eq!(spawn(HandleID(0), traverse, traverse).await, Err(InvocationError::InvalidArgument));
    let child = HandleID(spawn(cwd, traverse, traverse).await?);

    for handle in [cwd, view, sink, executable] {
        kernel_close(handle)?;
    }

    let mut bytes = [0; 128];
    assert_eq!(
        kernel_invoke(
            output,
            Invocation::Socket(SocketOp::TryRead {
                buffer_ptr: bytes.as_mut_ptr() as usize,
                len: bytes.len(),
            }),
            ctx,
        ).await,
        Err(InvocationError::WouldBlock),
    );
    kernel_invoke(child, Invocation::Proc(ProcOp::Resume), ctx).await?;

    let count = kernel_invoke(
        output,
        Invocation::File(FileOp::Read {
            offset: usize::MAX,
            buffer_ptr: bytes.as_mut_ptr() as usize,
            len: bytes.len(),
        }),
        ctx,
    ).await?;

    let payload_offset = HEADER_LEN + START_PREFIX_LEN;
    let header = FrameHeader::new(KIND_BYTES, START | END, (START_PREFIX_LEN + payload.len()) as u32)
        .expect("namespace probe frame");
    let prefix = StartPrefix { payload_len: payload.len() as u64, display_len: None };
    assert_eq!(count, payload_offset + payload.len());
    assert_eq!(&bytes[..HEADER_LEN], &header.encode());
    assert_eq!(&bytes[HEADER_LEN..payload_offset], &prefix.encode());
    assert_eq!(&bytes[payload_offset..count], payload);

    kernel_invoke(child, Invocation::Wait(WaitOp::One(Signal::TERMINATED)), ctx).await?;
    let mut info = ProcInfo::zeroed();
    kernel_invoke(
        child,
        Invocation::Proc(ProcOp::GetInfo { info_ptr: (&mut info as *mut ProcInfo) as usize }),
        ctx,
    ).await?;
    assert_eq!(info.user, child_user);
    assert!(info.successful(), "private vtest exited with code {}", info.term_code);

    kernel_close(child)?;
    kernel_close(output)?;
    crate::klogln!(Info, "Test/Guest", "Private child resolved ../../somefile after launcher close");
    Ok(())
}
