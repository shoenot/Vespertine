use vespertine_abi::{
    PathOp,
    UserID,
};

use super::*;
use crate::read_consistently;
use crate::storage::fs::backing::{
    CommitAt, CreateKind, RemoveKind, RenameOptions,
};

struct Target<'a> {
    parent: Location,
    dir: DirRef,
    held: Authority,
    name: Name<'a>,
    directory_required: bool,
    slot: Option<Edge>,
}

impl ReadAttempt {
    fn commit_at(&self, target: &DirRef) -> Result<CommitAt> {
        let clock = target.clock();
        match &self.0[..] {
            [(seen, epoch)] if Arc::ptr_eq(seen, &clock) => Ok(CommitAt::Epoch(*epoch)),
            // A single backend cannot atomically commit against another backend's epoch.
            _ => Err(Error::CrossDeviceLink),
        }
    }
}

impl NamespaceCap {
    async fn target<'a>(&self, attempt: &mut ReadAttempt, start: &Start<'_>, path: Path<'a>) -> Result<Target<'a>> {
        let mut cursor = self.start(attempt, start, path.0.starts_with('/')).await?;
        let mut parts = path.0.split('/').filter(component_present as fn(&&str) -> bool);
        let name = Name::new(parts.next_back().ok_or(Error::AccessDenied)?)?;
        for part in parts {
            cursor.step(attempt, part).await?;
        }
        cursor.authorize(attempt, directory_request(R::TRAVERSE, NONE)).await?;
        let (dir, held, slot) = match cursor.location.edge().node.as_ref() {
            Node::Backing { dir, .. } => (dir.clone(), cursor.current(), None),
            // beside bindings, a slot is the only name a view lets you create
            Node::Synthetic { children, .. } => {
                let slot = children.get(name.as_str()).ok_or(Error::AccessDenied)?;
                let Node::Slot { dir, parent } = slot.node.as_ref() else { return Err(Error::AccessDenied) };
                attempt.observe(dir).await?;
                (dir.clone(), cursor.slot_parent(slot, *parent), Some(slot.clone()))
            },
            _ => return Err(Error::NotDirectory),
        };
        Ok(Target { dir, held, slot, parent: cursor.location, name, directory_required: path.0.ends_with('/') })
    }

    pub(super) async fn edit(&self, start: Start<'_>, path: Path<'_>, edit: PathOp, owner: UserID) -> Result<Option<Opened>> {
        for _ in 0..4 {
            let (target, at) = read_consistently!(attempt, {
                let target = self.target(attempt, &start, path).await?;
                let at = attempt.commit_at(&target.dir)?;
                Ok((target, at))
            })?;
            if target.directory_required && matches!(edit, PathOp::Unlink | PathOp::CreateFile) {
                return Err(Error::NotDirectory);
            }
            if target.slot.is_some() && !matches!(edit, PathOp::CreateFile | PathOp::CreateDirectory) {
                return Err(Error::AccessDenied);
            }
            let result = match edit {
                PathOp::CreateFile | PathOp::CreateDirectory => {
                    let (kind, below) = match edit {
                        PathOp::CreateFile => (CreateKind::File, R::READ | R::WRITE),
                        _ => (CreateKind::Directory, NONE),
                    };
                    target.held.below.err_if_no(below)?;
                    let parent = Authority::new(R::CREATE & target.held.here, below);
                    target.dir.create(target.name, parent, kind, owner, at).await.map(Some)
                },
                PathOp::Unlink | PathOp::RemoveDirectory => {
                    let kind = if matches!(edit, PathOp::Unlink) { RemoveKind::File } else { RemoveKind::Directory };
                    target.dir.unlink(target.name, target.held, kind, at).await.map(|_| None)
                },
            };
            match result {
                Err(Error::StalePrecondition) => continue,
                Ok(Some(child)) => {
                    let name = target.name.as_str();
                    return Ok(Some(match &target.slot {
                        Some(slot) => finish_slot(target.parent, name, slot, child)?,
                        None => finish_child(target.parent, name, child)?,
                    }));
                },
                Ok(None) => return Ok(None),
                Err(error) => return Err(error),
            }
        }
        Err(Error::WouldBlock)
    }

    async fn pair<'a>(&self, start: &Start<'_>, from: Path<'a>, to: Path<'a>) -> Result<(Target<'a>, Target<'a>, CommitAt)> {
        read_consistently!(attempt, {
            let source = self.target(attempt, start, from).await?;
            let dest = self.target(attempt, start, to).await?;
            if source.slot.is_some() || dest.slot.is_some() {
                return Err(Error::AccessDenied);
            }
            if !source.parent.same_binding(&dest.parent) {
                return Err(Error::CrossDeviceLink);
            }
            let at = attempt.commit_at(&source.dir)?;
            Ok((source, dest, at))
        })
    }

    pub(super) async fn rename(&self, start: Start<'_>, from: Path<'_>, to: Path<'_>, replace: bool) -> Result<()> {
        for _ in 0..4 {
            let (source, dest, at) = self.pair(&start, from, to).await?;
            let options = RenameOptions { directory_required: source.directory_required || dest.directory_required, replace };
            let result = source.dir.rename(source.name, source.held, dest.dir.as_ref(), dest.name, dest.held, options, at).await;
            if result != Err(Error::StalePrecondition) {
                return result;
            }
        }
        Err(Error::WouldBlock)
    }

    pub(super) async fn link(&self, start: Start<'_>, from: Path<'_>, to: Path<'_>) -> Result<()> {
        for _ in 0..4 {
            let (source, dest, at) = self.pair(&start, from, to).await?;
            if source.directory_required || dest.directory_required {
                return Err(Error::NotDirectory);
            }
            let result = source.dir.link(source.name, source.held, dest.dir.as_ref(), dest.name, dest.held, at).await;
            if result != Err(Error::StalePrecondition) {
                return result;
            }
        }
        Err(Error::WouldBlock)
    }
}
