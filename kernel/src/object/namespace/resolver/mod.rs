pub mod adapter;
mod mutation;
mod projection;

use alloc::collections::btree_map::{
    BTreeMap,
    Entry,
};
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;

use vespertine_abi::{
    ACCEPT_DIRECTORY,
    AccessRights as R,
    Delegation,
    LinkPolicy,
    ObjectType,
};

use crate::object::help::RightsWrapper;
use crate::object::invoke::InvocationError as Error;
use crate::object::namespace::resolver::projection::Views;
use crate::object::vfs::FileDescription;
use crate::object::{
    InvocationResult as Result,
    KObj,
    KernelFile,
};
use crate::storage::fs::backing::{
    BackingOpened, ClockRef, DirRef, Entry as BackingEntry, Identity, Mount, Name, OpenRequest, OpenValue, Rights as Authority,
};

const NONE: R = R::new();
const SYNTHETIC_OPS: R = R::TRAVERSE.union(R::LIST);
const ALL: R = R::all();
type Children = BTreeMap<String, Edge>;

#[derive(Debug, Clone)]
struct Edge {
    volume: Option<Identity>,
    binding: Option<Identity>,
    node: Arc<Node>,
    ceiling: Authority,
    delegation: Delegation,
}

#[derive(Debug)]
enum Node {
    Synthetic { children: Children, keep_empty: bool, views: projection::Views<Node> },
    Backing { id: Identity, dir: DirRef },
    Object { id: Identity, kind: ObjectType, description: Option<KObj> },
    File { id: Identity, file: Arc<dyn KernelFile> },
    Slot { dir: DirRef, parent: Authority },
}

impl Node {
    fn object_type(&self) -> ObjectType {
        match self {
            Self::Synthetic { .. } | Self::Backing { .. } => ObjectType::Directory,
            Self::Object { kind, .. } => *kind,
            Self::File { .. } | Self::Slot { .. } => ObjectType::File,
        }
    }

    fn identity(&self) -> Option<&Identity> {
        match self {
            Self::Synthetic { .. } | Self::Slot { .. } => None,
            Self::Backing { id, .. } | Self::Object { id, .. } | Self::File { id, .. } => Some(id),
        }
    }
}

impl Edge {
    fn child_node(node: Node) -> Self {
        let below = if node.object_type() == ObjectType::Directory { ALL } else { NONE };
        Self { node: Arc::new(node), ceiling: Authority::new(ALL, below), delegation: Delegation::Inheritable, volume: None, binding: None }
    }

    fn mount(mount: Mount) -> Self {
        let (volume, binding) = (Some(mount.id.clone()), Some(mount.id.clone()));
        Self { volume, binding, ..Self::child_node(Node::Backing { id: mount.id, dir: mount.dir }) }
    }

    fn from_lookup(entry: BackingEntry) -> Self {
        match entry {
            BackingEntry::Directory { id, dir } => Self::child_node(Node::Backing { id, dir }),
            BackingEntry::Object { id, kind } => Self::child_node(Node::Object { id, kind, description: None }),
            BackingEntry::Mount(mount) => Self::mount(mount),
        }
    }

    fn through(&self, entry: Edge) -> Edge {
        Edge {
            volume: self.volume.clone(),
            binding: self.binding.clone(),
            node: entry.node,
            ceiling: entry.ceiling.limited_by(self.ceiling),
            delegation: self.delegation.min(entry.delegation),
        }
    }
}

#[derive(Debug)]
struct TreeGrant(Edge);
#[derive(Debug)]
struct ObjectGrant(Edge);
#[derive(Debug)]
struct SlotGrant(Edge);

#[derive(Debug)]
enum BindingSource {
    Tree(TreeGrant),
    Object(ObjectGrant),
    Slot(SlotGrant),
    Directory,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct AbsolutePathBuf(String);

#[derive(Debug)]
struct Binding {
    at: AbsolutePathBuf,
    source: BindingSource,
}

fn valid_name(name: &str) -> bool { Name::new(name).is_ok() }

impl AbsolutePathBuf {
    fn new(path: &str) -> Result<Self> {
        if path.len() > 4096 {
            return Err(Error::InvalidArgument);
        }
        let rest = path.strip_prefix('/').ok_or(Error::InvalidArgument)?;
        if rest.split('/').count() > 64 {
            return Err(Error::InvalidArgument);
        }
        if !rest.is_empty() && !rest.split('/').all(valid_name) {
            return Err(Error::InvalidArgument);
        }
        Ok(Self(String::from(path)))
    }
}

#[derive(Debug, Default)]
struct BuildDir {
    entries: BTreeMap<String, BuildEntry>,
    keep_empty: bool,
}

#[derive(Debug)]
enum BuildEntry {
    Parent(BuildDir),
    Bound(Edge),
}

impl BuildDir {
    fn insert(&mut self, binding: Binding) -> Result<()> {
        let path = binding.at.0.strip_prefix('/').ok_or(Error::InvalidArgument)?;
        if path.is_empty() {
            return Err(Error::InvalidArgument);
        };

        let mut edge = match binding.source {
            BindingSource::Tree(t) => t.0,
            BindingSource::Object(o) => o.0,
            BindingSource::Slot(s) => s.0,
            BindingSource::Directory => return self.insert_directory(path),
        };
        edge.binding = Some(Arc::new(()));

        let mut parent = self;
        let mut parts = path.split('/').peekable();
        while let Some(name) = parts.next() {
            let slot = parent.entries.entry(String::from(name));
            if parts.peek().is_none() {
                return match slot {
                    Entry::Vacant(slot) => {
                        slot.insert(BuildEntry::Bound(edge));
                        Ok(())
                    },
                    Entry::Occupied(_) => Err(Error::InvalidArgument),
                };
            }

            parent = match slot.or_insert_with(|| BuildEntry::Parent(BuildDir::default())) {
                BuildEntry::Parent(child) => child,
                BuildEntry::Bound(_) => return Err(Error::InvalidArgument),
            };
        }
        Err(Error::InvalidArgument)
    }

    fn insert_directory(&mut self, path: &str) -> Result<()> {
        let mut parent = self;
        for name in path.split('/') {
            parent = match parent.entries.entry(String::from(name)).or_insert_with(|| BuildEntry::Parent(BuildDir::default())) {
                BuildEntry::Parent(child) => child,
                BuildEntry::Bound(_) => return Err(Error::InvalidArgument),
            };
        }
        Ok(())
    }

    fn freeze(self) -> Edge {
        let children = self
            .entries
            .into_iter()
            .map(|(name, entry)| {
                let child = match entry {
                    BuildEntry::Parent(dir) => dir.freeze(),
                    BuildEntry::Bound(edge) => edge,
                };
                (name, child)
            })
            .collect();

        Edge {
            volume: None,
            binding: None,
            node: Node::synthetic(children, self.keep_empty),
            ceiling: Authority::new(SYNTHETIC_OPS, ALL),
            delegation: Delegation::Inheritable,
        }
    }
}

#[derive(Debug)]
struct Namespace {
    root: Edge,
    views: Views<Namespace>,
}

impl Namespace {
    fn build(bindings: impl IntoIterator<Item = Binding>) -> Result<Arc<Self>> {
        let mut root = BuildDir::default();
        for binding in bindings {
            root.insert(binding)?
        }
        Ok(Self::from_root(root.freeze()))
    }
}

#[derive(Debug, Clone)]
struct Frame {
    name: String,
    edge: Edge,
}

#[derive(Debug, Clone)]
struct Location {
    namespace: Arc<Namespace>,
    route: Vec<Frame>,
}

impl Location {
    fn root(ns: &Arc<Namespace>) -> Self {
        Self { namespace: ns.clone(), route: vec![Frame { name: String::new(), edge: ns.root.clone() }] }
    }

    fn edge(&self) -> &Edge { &self.route.last().expect("A location always has a root").edge }

    fn child(&mut self, name: &str, mut child: Edge) {
        if child.volume.is_none() {
            child.volume = self.edge().volume.clone();
        }

        let inherited = self.edge().ceiling.below;

        let direct = if matches!(child.node.as_ref(), Node::Synthetic { .. }) && child.binding.is_none() { ALL } else { inherited };

        child.delegation = child.delegation.min(self.edge().delegation);

        child.ceiling = child.ceiling.limited_by(Authority::new(direct, inherited));

        self.route.push(Frame { name: String::from(name), edge: child });
    }

    fn same_binding(&self, other: &Location) -> bool {
        fn bindings(location: &Location) -> impl Iterator<Item = *const ()> + '_ {
            location.route.iter().filter_map(|frame| frame.edge.binding.as_ref().map(|id| Arc::as_ptr(id).cast()))
        }
        Arc::ptr_eq(&self.namespace, &other.namespace) && bindings(self).eq(bindings(other))
    }

    fn path(&self) -> AbsolutePathBuf {
        let mut path = String::new();
        for frame in self.route.iter().skip(1) {
            path.push('/');
            path.push_str(&frame.name);
        }
        if path.is_empty() {
            path.push('/');
        }
        AbsolutePathBuf(path)
    }
}

#[derive(Debug)]
struct NamespaceCap {
    namespace: Arc<Namespace>,
    held: Authority,
}

#[derive(Debug)]
struct DirectoryCap {
    location: Location,
    held: Authority,
}

enum Start<'a> {
    Root,
    Cwd(&'a DirectoryCap),
}

enum Opened {
    Directory(DirectoryCap),
    Object { location: Location, description: KObj, rights: R },
}

impl Opened {
    fn directory(self) -> Result<DirectoryCap> {
        match self {
            Self::Directory(dir) => Ok(dir),
            _ => Err(Error::NotDirectory),
        }
    }

    fn export_object(&self, rights: R) -> Result<ObjectGrant> {
        let Self::Object { location, rights: held, .. } = self else { return Err(Error::TypeMismatch) };
        held.err_if_no(rights)?;
        Ok(ObjectGrant(Edge {
            volume: None,
            binding: None,
            node: location.edge().node.clone(),
            ceiling: Authority::new(rights, NONE),
            delegation: location.edge().delegation,
        }))
    }
}

#[derive(Clone, Copy)]
struct Path<'a>(&'a str);

impl<'a> Path<'a> {
    fn new(raw: &'a str) -> Result<Self> {
        if raw.is_empty() || raw.len() > 4096 || raw.as_bytes().contains(&0) {
            return Err(Error::InvalidArgument);
        }
        Ok(Self(raw))
    }
}

struct RelativePath<'a>(Path<'a>);

impl<'a> RelativePath<'a> {
    fn new(raw: &'a str) -> Result<Self> {
        if raw.starts_with('/') {
            return Err(Error::InvalidArgument);
        }
        Ok(Self(Path::new(raw)?))
    }
}

#[derive(Default)]
struct ReadAttempt(Vec<(ClockRef, u64)>);

impl ReadAttempt {
    async fn observe(&mut self, dir: &DirRef) -> Result<()> {
        let clock = dir.clock();
        if !self.0.iter().any(|(seen, _)| Arc::ptr_eq(seen, &clock)) {
            let epoch = clock.epoch().await?;
            self.0.push((clock, epoch));
        }
        Ok(())
    }

    async fn stable(&self) -> Result<bool> {
        for (clock, expected) in &self.0 {
            if clock.epoch().await? != *expected {
                return Ok(false);
            }
        }
        Ok(true)
    }
}

#[macro_export]
macro_rules! read_consistently {
    ($attempt:ident, $body:block) => {{
        let mut retries = 0;
        loop {
            let mut observation = ReadAttempt::default();
            let $attempt = &mut observation;
            let result = async { $body }.await;
            if observation.stable().await? {
                break result;
            }
            retries += 1;
            if retries == 4 {
                break Err(Error::WouldBlock);
            }
        }
    }};
}

#[cfg(feature = "diagnostics")]
pub(crate) mod tests;

fn directory_request(here: R, below: R) -> OpenRequest { OpenRequest::exact(Some(ObjectType::Directory), Authority::new(here, below)) }

enum Goal<'a> {
    Open(OpenRequest),
    Parent,
    Create(&'a mut String),
}

struct Cursor {
    location: Location,
    effective: Vec<Authority>,
}

impl Cursor {
    fn current(&self) -> Authority { *self.effective.last().unwrap() }

    async fn authorize(&self, attempt: &mut ReadAttempt, request: OpenRequest) -> Result<Authority> {
        match self.location.edge().node.as_ref() {
            Node::Backing { dir, .. } => {
                attempt.observe(dir).await?;
                dir.authorize_directory(self.current(), request).await
            },
            other => request.authorize(other.object_type(), self.current()),
        }
    }

    fn push(&mut self, name: &str, edge: Edge) {
        let below = self.current().below;
        let direct =
            if matches!(edge.node.as_ref(), Node::Synthetic { .. }) && edge.binding.is_none() { self.current().here } else { below };
        let rights = edge.ceiling.limited_by(Authority::new(direct, below));
        self.location.child(name, edge);
        self.effective.push(rights);
    }

    async fn step(&mut self, attempt: &mut ReadAttempt, part: &str) -> Result<()> {
        self.authorize(attempt, directory_request(R::TRAVERSE, NONE)).await?;
        match part {
            "." => {},
            ".." => {
                if self.effective.len() > 1 {
                    self.effective.pop();
                    self.location.route.pop();
                }
            },
            _ => {
                let name = Name::new(part)?;
                let edge = match self.location.edge().node.as_ref() {
                    Node::Synthetic { children, .. } => {
                        let edge = children.get(part).cloned().ok_or(Error::PathNotFound)?;
                        match edge.node.as_ref() {
                            Node::Slot { dir, parent } => {
                                attempt.observe(dir).await?;
                                edge.through(Edge::from_lookup(dir.lookup(name, self.slot_parent(&edge, *parent)).await?))
                            },
                            _ => edge,
                        }
                    },
                    Node::Backing { dir, .. } => Edge::from_lookup(dir.lookup(name, self.current()).await?),
                    _ => return Err(Error::NotDirectory),
                };
                self.push(part, edge);
            },
        }
        Ok(())
    }

    async fn walk(mut self, attempt: &mut ReadAttempt, path: Path<'_>, mut request: OpenRequest) -> Result<Opened> {
        if path.0.ends_with('/') {
            request.accept &= ACCEPT_DIRECTORY;
            if request.accept == 0 {
                return Err(Error::TypeMismatch);
            }
        }
        let held = match self.resolve(attempt, path.0, Goal::Open(request)).await? {
            Some(held) => held,
            None => self.authorize(attempt, request).await?,
        };
        finish(self.location, held)
    }

    async fn resolve(&mut self, attempt: &mut ReadAttempt, path: &str, goal: Goal<'_>) -> Result<Option<Authority>> {
        let request = match goal {
            Goal::Open(request) => Some(request),
            Goal::Parent => None,
            Goal::Create(_) => {
                let mut request = OpenRequest::exact(None, Authority::new(NONE, NONE));
                request.links = LinkPolicy::Follow;
                Some(request)
            },
        };
        let mut expanded;
        let mut remaining = path;
        let mut hops = 0;
        loop {
            remaining = remaining.trim_start_matches('/');
            if remaining.is_empty() {
                if matches!(goal, Goal::Create(_)) {
                    return Err(Error::AlreadyExists);
                }
                return Ok(None);
            }
            let (part, suffix) = remaining.split_at(remaining.find('/').unwrap_or(remaining.len()));
            if hops != 0 && part == ".." && self.location.edge().binding.is_some() {
                return Err(Error::CrossDeviceLink);
            }
            let last = request.filter(|_| suffix.trim_start_matches('/').is_empty() && part != "." && part != "..");
            let result = match last {
                Some(mut open) => {
                    if !suffix.is_empty() {
                        open.accept &= ACCEPT_DIRECTORY;
                        if open.accept == 0 {
                            return Err(Error::TypeMismatch);
                        }
                    }
                    self.open_last(attempt, part, open).await
                },
                None => self.step(attempt, part).await.map(|_| None),
            };
            match result {
                Ok(None) => {
                    remaining = suffix;
                    continue;
                },
                Ok(_) if matches!(goal, Goal::Create(_)) => return Err(Error::AlreadyExists),
                Ok(opened) => return Ok(opened),
                Err(Error::PathNotFound)
                    if last.is_some() &&
                        let Goal::Create(leaf) = goal =>
                {
                    if !suffix.is_empty() {
                        return Err(Error::NotDirectory);
                    }
                    leaf.push_str(part);
                    return Ok(None);
                },
                Err(Error::SymlinkLoop) => {},
                Err(error) => return Err(error),
            }
            let policy = request.map_or(LinkPolicy::Follow, |open| open.links);
            if policy == LinkPolicy::Reject || last.is_some() && policy != LinkPolicy::Follow || hops == 40 {
                return Err(Error::SymlinkLoop);
            }
            let Node::Backing { dir, .. } = self.location.edge().node.as_ref() else {
                return Err(Error::CrossDeviceLink);
            };
            let target = dir.read_link(Name::new(part)?, self.current()).await?;
            if target.len() + suffix.len() > 4096 {
                return Err(Error::NameTooLong);
            }
            let mut next = self.link_start(target)?;
            next.push_str(suffix);
            expanded = next;
            remaining = &expanded;
            hops += 1;
        }
    }

    fn link_start(&mut self, mut target: String) -> Result<String> {
        if !target.starts_with('/') {
            return Ok(target);
        }
        let route = &mut self.location.route;
        let root = route.iter().rposition(|frame| frame.edge.binding.is_some()).ok_or(Error::CrossDeviceLink)?;
        let mut rest = target.as_str();
        for frame in &route[1..=root] {
            loop {
                let (part, tail) = rest.split_once('/').unwrap_or((rest, ""));
                rest = tail;
                if part == "." || part.is_empty() && !rest.is_empty() {
                    continue;
                }
                if part != frame.name {
                    return Err(Error::CrossDeviceLink);
                }
                break;
            }
        }
        route.truncate(root + 1);
        self.effective.truncate(root + 1);
        target.drain(..target.len() - rest.len());
        Ok(target)
    }

    async fn open_last(&mut self, attempt: &mut ReadAttempt, part: &str, request: OpenRequest) -> Result<Option<Authority>> {
        match self.location.edge().node.as_ref() {
            Node::Backing { dir, .. } => {
                attempt.observe(dir).await?;
                let opened = dir.open_child(Name::new(part)?, self.current(), request).await?;
                self.location.child(part, opened_edge(opened.value));
                Ok(Some(opened.rights))
            },
            Node::Synthetic { children, .. }
                if let Some(slot) = children.get(part) &&
                    let Node::Slot { dir, parent } = slot.node.as_ref() =>
            {
                self.authorize(attempt, directory_request(R::TRAVERSE, NONE)).await?;
                attempt.observe(dir).await?;
                let opened = dir.open_child(Name::new(part)?, self.slot_parent(slot, *parent), request).await?;
                let held = opened.rights.limited_by(slot.ceiling);
                let child = slot.through(opened_edge(opened.value));
                self.location.child(part, child);
                Ok(Some(held))
            },
            _ => self.step(attempt, part).await.map(|_| None),
        }
    }

    fn slot_parent(&self, slot: &Edge, parent: Authority) -> Authority {
        Authority::new(parent.here, parent.below & slot.ceiling.here & self.current().below)
    }
}

fn opened_edge(value: OpenValue) -> Edge {
    match value {
        OpenValue::Directory { id, dir } => Edge::child_node(Node::Backing { id, dir }),
        OpenValue::Object { id, description, delegation } => {
            let mut edge = Edge::child_node(Node::Object { id, kind: description.object_type(), description: Some(description) });
            edge.delegation = delegation;
            edge
        },
        OpenValue::Mount(mount) => Edge::mount(mount),
    }
}

fn finish_child(mut location: Location, name: &str, opened: BackingOpened) -> Result<Opened> {
    location.child(name, opened_edge(opened.value));
    finish(location, opened.rights)
}

fn finish_slot(mut location: Location, name: &str, slot: &Edge, opened: BackingOpened) -> Result<Opened> {
    location.child(name, slot.through(opened_edge(opened.value)));
    finish(location, opened.rights.limited_by(slot.ceiling))
}

fn finish(location: Location, held: Authority) -> Result<Opened> {
    match location.edge().node.as_ref() {
        Node::Object { description, .. } => {
            let description = description.clone().ok_or(Error::TypeMismatch)?;
            Ok(Opened::Object { location, description, rights: held.here })
        },
        Node::File { file, .. } => {
            if held.here.contains(R::WRITE) && file.page_cache().is_some_and(|cache| cache.is_executing()) {
                return Err(Error::TextBusy);
            }
            let description: KObj = Arc::new(FileDescription::new(file.clone()));
            Ok(Opened::Object { location, description, rights: held.here })
        },
        _ => Ok(Opened::Directory(DirectoryCap { location, held })),
    }
}

impl NamespaceCap {
    fn root(&self) -> Cursor {
        let location = Location::root(&self.namespace);
        let effective = vec![location.edge().ceiling.limited_by(self.held)];
        Cursor { location, effective }
    }

    async fn replay(&self, attempt: &mut ReadAttempt, location: &Location) -> Result<Cursor> {
        if !Arc::ptr_eq(&self.namespace, &location.namespace) {
            return Err(Error::AccessDenied);
        }
        let mut cursor = self.root();
        for frame in location.route.iter().skip(1) {
            cursor.authorize(attempt, directory_request(R::TRAVERSE, NONE)).await?;
            let valid = match cursor.location.edge().node.as_ref() {
                Node::Synthetic { children, .. } => match children.get(&frame.name) {
                    Some(edge) => match edge.node.as_ref() {
                        Node::Slot { dir, parent } => {
                            attempt.observe(dir).await?;
                            let saved = frame.edge.node.identity().ok_or(Error::PathNotFound)?;
                            dir.matches_child(Name::new(&frame.name)?, saved, cursor.slot_parent(edge, *parent)).await?
                        },
                        _ => Arc::ptr_eq(&edge.node, &frame.edge.node),
                    },
                    None => false,
                },
                Node::Backing { dir, .. } => {
                    let saved = frame.edge.node.identity().ok_or(Error::PathNotFound)?;
                    dir.matches_child(Name::new(&frame.name)?, saved, cursor.current()).await?
                },
                _ => false,
            };
            if !valid {
                return Err(Error::PathNotFound);
            }
            cursor.push(&frame.name, frame.edge.clone());
        }
        Ok(cursor)
    }

    async fn start(&self, attempt: &mut ReadAttempt, start: &Start<'_>, absolute: bool) -> Result<Cursor> {
        match (absolute, start) {
            (false, Start::Cwd(cwd)) => {
                cwd.held.here.err_if_no(R::TRAVERSE)?;
                let cursor = self.replay(attempt, &cwd.location).await?;
                cursor.authorize(attempt, directory_request(R::TRAVERSE, NONE)).await?;
                Ok(cursor)
            },
            _ => Ok(self.root()),
        }
    }

    async fn open(&self, start: Start<'_>, path: Path<'_>, request: OpenRequest) -> Result<Opened> {
        read_consistently!(attempt, { self.start(attempt, &start, path.0.starts_with('/')).await?.walk(attempt, path, request).await })
    }

    async fn view_path(&self, cwd: &DirectoryCap) -> Result<AbsolutePathBuf> {
        read_consistently!(attempt, { Ok(self.start(attempt, &Start::Cwd(cwd), false).await?.location.path()) })
    }

    async fn object_path(&self, opened: &Opened) -> Result<AbsolutePathBuf> {
        let Opened::Object { location, .. } = opened else { return Err(Error::TypeMismatch) };
        read_consistently!(attempt, { Ok(self.replay(attempt, location).await?.location.path()) })
    }
}

impl DirectoryCap {
    async fn open_beneath(&self, path: RelativePath<'_>, request: OpenRequest) -> Result<Opened> {
        read_consistently!(attempt, {
            let cursor = Cursor { location: self.location.clone(), effective: vec![self.held] };
            cursor.walk(attempt, path.0, request).await
        })
    }

    async fn export_tree(&self, wanted: Authority) -> Result<TreeGrant> {
        let held = self.held.require(wanted)?;
        if let Node::Backing { dir, .. } = self.location.edge().node.as_ref() {
            dir.check_live().await?;
        }
        Ok(TreeGrant(Edge {
            node: self.location.edge().node.clone(),
            volume: self.location.edge().volume.clone(),
            binding: None,
            ceiling: held,
            delegation: self.location.edge().delegation,
        }))
    }
}
