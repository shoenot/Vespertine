use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::mem::ManuallyDrop;

use vespertine_abi::{
    AccessRights,
    CapabilityGrant,
    CapabilityID,
    Delegation,
    GrantMode,
    GrantRequest,
    HandleID,
    ProcSignalSet,
    TransferFlags,
};
use vstd::Process;
use vstd::exec::{
    Namespace,
    NamespaceBinding,
    NamespaceSource,
};
use vstd::fs::{
    open_directory_from,
    resolve_from,
};
use vstd::launcher::cwd_rights;
use vstd::prelude::*;
use vsys::{
    SysSpawnArgs,
    sys_spawn,
};

use crate::handle::Owned;
use crate::issue::Identity;

const ROOT_RIGHTS: AccessRights = AccessRights::TRAVERSE.union(AccessRights::LIST);

#[derive(Debug)]
pub struct ChildSpec {
    pub name: String,
    pub exec_path: Option<AbsPath>,
    pub image: Image,
    pub identity: Identity,
    pub pool: Owned,
    pub view: View,
    pub slots: Vec<Slot>,
    pub stdio: Stdio,
    pub invocation_name: String,
    pub args: Vec<String>,
    pub image_env: Vec<u8>,
    pub startup: Vec<u8>,
    pub caught: ProcSignalSet,
    pub suspended: bool,
    pub task_group: Option<Owned>,
}

#[derive(Debug)]
pub struct Granted {
    pub handle: Owned,
    pub rights: AccessRights,
    pub below: AccessRights,
}

#[derive(Debug)]
pub enum View {
    Build { bindings: Vec<Binding>, cwd: AbsPath, cwd_below: AccessRights },
    Inherit { root: Granted, cwd: Granted },
}

#[derive(Debug)]
pub enum Image {
    Static(Owned),
    Dynamic { image: Owned, interpreter: Owned },
}

#[derive(Debug)]
pub struct Binding {
    pub at: AbsPath,
    pub source: BindingSource,
    pub delegation: Delegation,
}

#[derive(Debug)]
pub enum BindingSource {
    Tree { grant: Owned, here: AccessRights, below: AccessRights },
    Object { handle: Owned, rights: AccessRights },
    CreateSlot { grant: Owned, rights: AccessRights },
    Directory,
}

#[derive(Debug)]
pub struct Slot {
    pub tag: CapabilityID,
    pub handle: Owned,
    pub rights: AccessRights,
    pub descendant_rights: AccessRights,
    pub delegation: Delegation,
}

#[derive(Debug, Default)]
pub struct Stdio {
    pub source: Option<Owned>,
    pub sink: Option<Owned>,
    pub report: Option<Owned>,
}

/// an absolute path in a child's view
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AbsPath(String);

impl AbsPath {
    pub fn new(path: impl Into<String>) -> Result<Self, Error> {
        let path = path.into();
        let valid = path.starts_with('/') &&
            (path == "/" || !path.ends_with('/')) &&
            path.split('/').skip(1).all(|part| path == "/" || (!part.is_empty() && part != "." && part != ".."));
        if !valid {
            return Err(Error::invalid_argument(format!("'{path}' is not a normalized absolute path")));
        }
        Ok(Self(path))
    }

    pub fn as_str(&self) -> &str { &self.0 }
}

/// build the child's view, resolve its cwd there, and spawn it
/// makes no policy decisions: everything comes from `spec`
pub fn construct(manager: HandleID, spec: ChildSpec) -> Result<Process, Error> {
    let context = |error: Error| error.context(format_args!("constructing '{}'", spec.name));

    // keeps a built namespace and its cwd handle alive until the spawn
    let mut _built = None;
    let (root, cwd) = match &spec.view {
        View::Build { bindings, cwd, cwd_below } => {
            let view = create_view(manager, bindings).map_err(context)?;
            let handle = Owned::new(
                open_directory_from(&Path::new(cwd.as_str()), view.handle(), HandleID::NONE, cwd_rights(*cwd_below), *cwd_below)
                    .map_err(|error| context(error.context(format_args!("opening cwd '{}' in the child view", cwd.as_str()))))?,
            );
            let placed = ((view.handle(), ROOT_RIGHTS, view.descendant_ceiling()), (handle.id(), cwd_rights(*cwd_below), *cwd_below));
            _built = Some((view, handle));
            placed
        },
        View::Inherit { root, cwd } => ((root.handle.id(), root.rights, root.below), (cwd.handle.id(), cwd.rights, cwd.below)),
    };

    let (executable, interpreter) = match &spec.image {
        Image::Static(image) => (image, None),
        Image::Dynamic { image, interpreter } => (image, Some(interpreter)),
    };
    if let Some(path) = &spec.exec_path {
        verify_exec_path(root.0, path, executable).map_err(context)?;
    }

    let capabilities: Vec<GrantRequest> = spec
        .slots
        .iter()
        .map(|slot| {
            GrantRequest::new(
                CapabilityGrant {
                    id: slot.handle.id(),
                    rights: slot.rights,
                    descendant_rights: slot.descendant_rights,
                    capability: slot.tag,
                },
                if vespertine_abi::tag::is_attachment(slot.tag) { GrantMode::Inherit } else { GrantMode::Explicit },
                slot.delegation,
            )
        })
        .collect();
    let args = encode_args(&spec.args).map_err(context)?;

    let mut transfer_flags = TransferFlags::explicit_stdio();
    if spec.task_group.is_some() {
        transfer_flags = transfer_flags.insert(TransferFlags::EXPLICIT_GROUP);
    }
    if matches!(&spec.view, View::Build { .. }) {
        transfer_flags = transfer_flags.insert(TransferFlags::INSTALL_VIEW);
    }

    let handle = sys_spawn(
        manager,
        SysSpawnArgs {
            transfer_flags,
            name: &spec.name,
            exec_handle: executable.id(),
            interpreter: interpreter.map_or(HandleID::NONE, Owned::id),
            root_handle: root.0,
            root_rights: root.1,
            root_descendant_rights: root.2,
            cwd_handle: cwd.0,
            cwd_rights: cwd.1,
            cwd_descendant_rights: cwd.2,
            source: spec.stdio.source.as_ref().map_or(HandleID::NONE, Owned::id),
            sink: spec.stdio.sink.as_ref().map_or(HandleID::NONE, Owned::id),
            report: spec.stdio.report.as_ref().map_or(HandleID::NONE, Owned::id),
            credentials: spec.identity.credentials(),
            capabilities: &capabilities,
            invocation_name: &spec.invocation_name,
            args: &args,
            env: &spec.image_env,
            start_suspended: spec.suspended,
            pool: spec.pool.id(),
            startup: &spec.startup,
            task_group: spec.task_group.as_ref().map_or(HandleID::NONE, Owned::id),
            caught: spec.caught,
            exec_path: spec.exec_path.as_ref().map_or("", AbsPath::as_str),
        },
    )
    .map_err(|error| context(Error::from(error)))?;
    Ok(Process::from_handle(HandleID(handle)))
}

fn create_view(manager: HandleID, bindings: &[Binding]) -> Result<Namespace, Error> {
    let records: Vec<NamespaceBinding<'_>> = bindings
        .iter()
        .map(|binding| match &binding.source {
            BindingSource::Tree { grant, here, below } => NamespaceBinding {
                delegation: binding.delegation,
                destination: binding.at.as_str(),
                source: NamespaceSource::Tree { handle: grant.id(), descendant_ceiling: *below },
                ceiling: *here,
            },
            BindingSource::Object { handle, rights } => NamespaceBinding {
                delegation: binding.delegation,
                destination: binding.at.as_str(),
                source: NamespaceSource::Object(handle.id()),
                ceiling: *rights,
            },
            BindingSource::CreateSlot { grant, rights } => NamespaceBinding {
                delegation: binding.delegation,
                destination: binding.at.as_str(),
                source: NamespaceSource::Slot(grant.id()),
                ceiling: *rights,
            },
            BindingSource::Directory => NamespaceBinding {
                delegation: binding.delegation,
                destination: binding.at.as_str(),
                source: NamespaceSource::Directory,
                ceiling: AccessRights::new(),
            },
        })
        .collect();
    Namespace::create_with_manager(manager, &records).map_err(|error| error.context("creating the child view"))
}

fn encode_args(args: &[String]) -> Result<Vec<u8>, Error> {
    let mut bytes = Vec::new();
    for arg in args {
        if arg.as_bytes().contains(&0) {
            return Err(Error::invalid_argument("argument contains NUL".into()));
        }
        bytes.extend_from_slice(arg.as_bytes());
        bytes.push(0);
    }
    Ok(bytes)
}

fn verify_exec_path(root: HandleID, path: &AbsPath, executable: &Owned) -> Result<(), Error> {
    let resolved = Owned::new(resolve_from(&Path::new(path.as_str()), root, HandleID::NONE, AccessRights::READ)?);

    let expected = ManuallyDrop::new(File::from_handle(executable.id())).stat()?;
    let actual = ManuallyDrop::new(File::from_handle(resolved.id())).stat()?;
    if expected.device != actual.device || expected.inode != actual.inode {
        return Err(Error::access_denied(format!("executable path '{}' resolves to a different file", path.as_str())));
    }
    Ok(())
}
