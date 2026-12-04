use core::sync::atomic::{AtomicUsize, Ordering};

use alloc::{boxed::Box, collections::btree_map::{BTreeMap, Entry}, sync::Arc};
use async_trait::async_trait;
use vespertine_abi::{AccessRights, Invocation, ObjectType};

use crate::object::{fs::directory::{self, validate_child_name}, invoke::{InvocationError, InvokeContext}, obj::KernelObject};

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

#[derive(Debug)]
enum DirectoryNode {
    Synthetic(Arc<SyntheticDir>),
    Backing(Arc<dyn KernelObject>),
}

#[derive(Debug)]
enum ParentEdge {
    Virtual(Arc<ViewDir>),
    Physical(Arc<ViewDir>),
}

#[derive(Debug)]
struct ViewDir {
    view_id: usize,
    node: DirectoryNode,
    ceiling: AccessRights,
    parent: Option<ParentEdge>,

    // set at a subtree binding and inherited by its physical descendants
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
}

#[derive(Debug)]
pub(crate) struct SubtreeGrant {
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

    async fn invoke(
        &self,
        _invocation: Invocation,
        _calling_rights: AccessRights,
        _ctx: InvokeContext<'_>,
    ) -> Result<usize, InvocationError> {
        Err(InvocationError::UnsupportedOperation)
    }
}
