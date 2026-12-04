use core::sync::atomic::{AtomicUsize, Ordering};

use alloc::{boxed::Box, collections::btree_map::{BTreeMap, Entry}, sync::Arc};
use async_trait::async_trait;
use vespertine_abi::{AccessRights, DirectoryOp, Invocation, ObjectType, UserID};
use vespertine_common::path::{Component, Components};

use crate::{object::{fs::directory::{self, validate_child_name}, help::RightsWrapper, invoke::{InvocationError, InvokeContext}, namespace::{NAMESPACE_PATH_LOCK, copy_path}, obj::KernelObject}, process::current_process};

use super::PATH_MAX;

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

    // cwd under /Work/projects validates physical edges up to /Work and then switches to the
    // virtual / namespace root
    async fn validate_start_locked(&self, start: &ViewDir, user: UserID) -> Result<(), InvocationError> {
        if start.view_id != self.root.view_id {
            return Err(InvocationError::AccessDenied);
        }

        start.available_rights(user).err_if_no(AccessRights::TRAVERSE)?;

        let mut current = start;
        loop {
            match &current.parent {
                Some(ParentEdge::Virtual(parent)) => {
                    current = parent.as_ref();
                },
                Some(ParentEdge::Physical(parent)) => {
                    let (DirectoryNode::Backing(child), DirectoryNode::Backing(backing_parent)) =
                        (&current.node, &parent.node)
                    else {
                        return Err(InvocationError::InvalidArgument);
                    };

                    child.as_directory()
                        .ok_or(InvocationError::NotDirectory)?
                        .validate_parent(backing_parent.as_ref())
                        .await?;

                    current = parent.as_ref();
                },
                None => {
                    return if core::ptr::eq(current, self.root.as_ref()) {
                        Ok(())
                    } else {
                        Err(InvocationError::AccessDenied)
                    };
                },
            }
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
        &self,
        _invocation: Invocation,
        _calling_rights: AccessRights,
        _ctx: InvokeContext<'_>,
    ) -> Result<usize, InvocationError> {
        Err(InvocationError::UnsupportedOperation)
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
