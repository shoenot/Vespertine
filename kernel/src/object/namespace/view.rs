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
        backing: Arc<dyn KernelObject>,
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
    Backing(Arc<dyn KernelObject>),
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
        backing: Arc<dyn KernelObject>,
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
                    if backing.as_directory().is_none() {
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

        // Direct lookup can copy a location. Its synthetic layout still identifies the same root.
        let root = start.checked_root_locked().await?;
        match (&root.node, &self.root.node) {
            (DirectoryNode::Synthetic(actual), DirectoryNode::Synthetic(expected))
                if Arc::ptr_eq(actual, expected) => Ok(()),
            _ => Err(InvocationError::AccessDenied),
        }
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

    fn physical_child(self: &Arc<Self>, backing: Arc<dyn KernelObject>) -> Arc<Self> {
        Arc::new(Self { 
            view_id: self.view_id, 
            node: DirectoryNode::Backing(backing),
            ceiling: self.ceiling, 
            parent: Some(ParentEdge::Physical(self.clone())), 
            binding_id: self.binding_id,
        })
    }

    fn available_rights(&self, user: UserID) -> AccessRights {
        match &self.node {
            DirectoryNode::Synthetic(_) => self.ceiling,
            DirectoryNode::Backing(backing) => {
                self.ceiling & object_rights(backing.as_ref(), user)
            },
        }
    }

    async fn lookup_visible(
        self: &Arc<Self>,
        name: &str,
    ) -> Result<ViewTarget, InvocationError> {
        let DirectoryNode::Backing(backing) = &self.node else {
            return self.lookup_synthetic(name);
        };

        validate_child_name(name)?;
        let directory = backing.as_directory().ok_or(InvocationError::NotDirectory)?;
        let child = directory.lookup_child(name).await?;

        if child.object_type() == ObjectType::Directory {
            Ok(ViewTarget::Directory(self.physical_child(child)))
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

    fn backing_object(&self) -> Result<&Arc<dyn KernelObject>, InvocationError> {
        match &self.node {
            DirectoryNode::Backing(object) => Ok(object),
            DirectoryNode::Synthetic(_) => Err(InvocationError::AccessDenied),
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

#[derive(Debug)]
pub struct SubtreeGrant {
    backing: Arc<dyn KernelObject>,
}

impl SubtreeGrant {
    pub(crate) fn backing(&self) -> Arc<dyn KernelObject> {
        self.backing.clone()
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
                        backing.invoke(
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
                let child = Arc::new(self.clone()).physical_child(backing);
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
    let work_grant = kernel_register_obj(
        Arc::new(SubtreeGrant { backing: work_object.clone() }),
        writable,
    );
    let reference_grant = kernel_register_obj(
        Arc::new(SubtreeGrant { backing: reference_object.clone() }),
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
    let view = HandleID(kernel_invoke(
        manager,
        Invocation::ProcessManager(ProcManOp::CreateNamespace {
            bindings_ptr: bindings.as_ptr() as usize,
            bindings_len: bindings.len(),
        }),
        ctx,
    ).await?);
    kernel_close(manager)?;
    kernel_close(work_grant)?;
    kernel_close(reference_grant)?;

    let traverse = AccessRights::TRAVERSE;
    let cwd = resolve(view, HandleID(0), "/Work/projects/vespertine", traverse).await?;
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
