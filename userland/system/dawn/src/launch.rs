use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::mem::ManuallyDrop;

use vconfig::manifest::{
    parse_manifest,
    validate_component,
};
use vconfig::policy::parse_policy;
use vespertine_abi::packet::MAX_FRAME_BODY;
use vespertine_abi::tag::*;
use vespertine_abi::{
    AccessRights as R,
    CapabilityID,
    STAT_DEVICE_EXT2,
};
use vstd::exec::Namespace;
use vstd::fs::{
    EntryKind,
    open_directory_from,
    resolve_from,
};
use vstd::launcher::cwd_rights;
use vstd::log::SystemLog;
use vstd::packet::PacketReader;
use vstd::prelude::*;
use vstd::vreg::{
    ResolvedApplication,
    VRegistryClient,
};
use vstd::{
    Process,
    launch_adapter,
};

use crate::boot::{
    self,
    BootCaps, BootVolumes,
};
use crate::construct::{
    AbsPath,
    Binding,
    BindingSource,
    ChildSpec,
    Granted,
    Image,
    Slot,
    Stdio,
    View,
    construct,
};
use crate::elf;
use crate::handle::Owned;
use crate::issue::{
    self,
    Account,
};
use crate::plan::{
    self,
    LaunchPlan,
    PlannedBind,
    config_error,
};

const APP_MEMORY: usize = 2 * 1024 * 1024 * 1024;

const UNBUNDLED_POLICY: &str = "/System/Policy/Unbundled.toml";

const REPORT_PACKET_LIMIT: usize = 64 * 1024;

const INTERPRETER: &str = "/System/Libraries/ld.so";
const LIBRARIES: &str = "/System/Libraries";
const LIBRARY_RIGHTS: R = R::TRAVERSE.union(R::LIST).union(R::READ).union(R::EXECUTE);
const BUNDLE_RIGHTS: R = R::TRAVERSE.union(R::LIST).union(R::READ).union(R::EXECUTE);
const TEMP_RIGHTS: R = R::TRAVERSE.union(R::LIST).union(R::READ).union(R::WRITE).union(R::CREATE).union(R::REMOVE);

const POSIXER: &str = "/Volumes/Root/System/Core/posixer";
const POSIXER_MEMORY: usize = 8 * 1024 * 1024;

pub struct Launcher {
    pub caps: BootCaps,
    pub view: Namespace,
    pub account: Account,
    pub volumes: BootVolumes,
}

pub struct Inputs {
    pub source: Option<Owned>,
    pub sink: Option<Owned>,
    pub report: Option<Owned>,
    pub root: Option<Granted>,
    pub cwd: Option<Granted>,
    pub offered: Vec<Slot>,
    pub args: Vec<String>,
    pub designated: Vec<Designation>,
    pub task_group: Option<Owned>,
}

pub struct Designation {
    pub at: AbsPath,
    pub granted: Granted,
    pub creatable: bool,
    pub explicit: bool,
}

pub enum Program {
    App { app: ResolvedApplication, image: Option<Owned> },
    File { name: String, image: Owned },
}

impl Program {
    pub fn label(&self) -> &str {
        match self {
            Self::App { app, .. } => &app.app_id,
            Self::File { name, .. } => name,
        }
    }
}

pub struct Prepared {
    pub program: Program,
    pub plan: LaunchPlan,
}

impl Launcher {
    pub fn prepare(&self, name: &str) -> Result<Prepared, Error> {
        let app = VRegistryClient::connect_from(self.view.handle(), HandleID::NONE)?.resolve(name)?;
        self.prepare_app(app, None)
    }

    pub fn prepare_file(&self, name: &str, image: Owned) -> Result<Prepared, Error> {
        validate_component(name, "program name").map_err(config_error)?;
        if let Some(app) = self.owning_app(name, &image)? {
            return self.prepare_app(app, Some(image));
        }

        let policy = match self.read(UNBUNDLED_POLICY) {
            Err(error) if error.kind == ErrorKind::NotFound => {
                return Err(Error::access_denied("no launch policy for programs outside a bundle".into()));
            },
            text => parse_policy(&text?, UNBUNDLED_POLICY).map_err(config_error)?,
        };
        if policy.app != "unbundled" {
            return Err(Error::invalid_argument(format!("{UNBUNDLED_POLICY} must say app = \"unbundled\"")));
        }
        let plan = plan::plan_grants(&policy.grants, &policy.grants)?;
        Ok(Prepared { plan, program: Program::File { name: name.into(), image } })
    }

    fn prepare_app(&self, app: ResolvedApplication, image: Option<Owned>) -> Result<Prepared, Error> {
        validate_component(&app.binary, "application binary").map_err(config_error)?;

        let manifest_path = format!("{}/manifest.toml", app.bundle);
        let manifest = parse_manifest(&self.read(&manifest_path)?, &manifest_path).map_err(config_error)?;
        if manifest.application.id != app.app_id {
            return Err(Error::access_denied("registry app ID does not match the bundle manifest".into()));
        }

        let policy_path = format!("/System/Policy/Apps/{}.toml", app.app_id);
        let policy = match self.read(&policy_path) {
            Err(error) if error.kind == ErrorKind::NotFound => {
                return Err(Error::access_denied(format!("no launch policy for '{}'", app.app_id)));
            },
            text => parse_policy(&text?, &policy_path).map_err(config_error)?,
        };

        Ok(Prepared { plan: plan::plan(&manifest, &policy)?, program: Program::App { app, image } })
    }

    fn owning_app(&self, name: &str, image: &Owned) -> Result<Option<ResolvedApplication>, Error> {
        let app = match VRegistryClient::connect_from(self.view.handle(), HandleID::NONE)?.resolve(name) {
            Ok(app) => app,
            Err(error) if error.kind == ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        validate_component(&app.binary, "application binary").map_err(config_error)?;

        let path = format!("/Volumes/Root{}/bin/{}", app.bundle, app.binary);
        let bundled = match resolve_from(&Path::new(&path), self.view.handle(), HandleID::NONE, R::READ) {
            Ok(handle) => Owned::new(handle),
            Err(error) if error.kind == ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        let ours = ManuallyDrop::new(File::from_handle(bundled.id())).stat()?;
        let theirs = ManuallyDrop::new(File::from_handle(image.id())).stat()?;
        let same = ours.device == STAT_DEVICE_EXT2 && theirs.device == ours.device && theirs.inode == ours.inode;
        Ok(same.then_some(app))
    }

    pub fn realize(&self, prepared: Prepared, inputs: Inputs) -> Result<ChildSpec, Error> {
        let Prepared { program, plan } = prepared;
        let label = String::from(program.label());
        let (name, image, bundle) = match program {
            Program::App { app, image } => {
                let image = match image {
                    Some(image) => image,
                    None => {
                        let path = format!("/Volumes/Root{}/bin/{}", app.bundle, app.binary);
                        Owned::new(resolve_from(&Path::new(&path), self.view.handle(), HandleID::NONE, R::READ | R::EXECUTE)?)
                    },
                };
                (app.binary, image, Some(app.bundle))
            },
            Program::File { name, image } => (name, image, None),
        };
        let bundle = bundle.filter(|_| plan.root.is_none());
        let exec_path = bundle.as_deref().map(|path| AbsPath::new(format!("{path}/bin/{name}"))).transpose()?;
        let image = self.image(image)?;
        let dynamic = matches!(image, Image::Dynamic { .. });
        let env = self.environment(&label, dynamic)?;
        let mut bindings = Vec::new();
        let mut slots = inputs.offered;
        // directory trees bound in the child's view, for placing the working directory
        let mut trees: Vec<(String, R)> = Vec::new();
        let account_rights = plan.binds.iter().find_map(|bind| match bind {
            PlannedBind::Account { rights } => Some(*rights),
            _ => None,
        });

        for bind in &plan.binds {
            match bind {
                PlannedBind::Capability(spec) => {
                    for &(tag, rights) in spec.slots {
                        slots.push(Slot { tag, handle: self.system_capability(tag, rights)?, rights, descendant_rights: R::new() });
                    }
                },
                PlannedBind::Tree { path, at, rights } if path == at => {
                    bindings.push(Binding { at: AbsPath::new(path)?, source: boot::export_tree(&self.view, path, *rights)? });
                    trees.push((path.clone(), *rights));
                },
                PlannedBind::Home { rights } => {
                    let source = issue::export_home(self.volumes.root().handle.id(), &self.view, &self.account, *rights)?;
                    bindings.push(Binding { at: AbsPath::new(&self.account.home)?, source });
                    trees.push((self.account.home.clone(), *rights));
                },
                PlannedBind::System { rights } => {
                    let mut keep = Vec::new();
                    if account_rights.is_some() {
                        keep.push(self.account.root.as_str());
                    }
                    if dynamic {
                        keep.push(LIBRARIES);
                    }
                    self.bind_system(*rights, &keep, &mut bindings, &mut trees)?;
                },
                PlannedBind::Account { rights } => {
                    let source = issue::export(self.volumes.root().handle.id(), &self.view, &self.account.root, *rights)?;
                    bindings.push(Binding { at: AbsPath::new(&self.account.root)?, source });
                    trees.push((self.account.root.clone(), *rights));
                },
                PlannedBind::Service(name) => {
                    bindings.push(boot::service_binding(&self.view, name)?);
                },
                PlannedBind::Tree { .. } | PlannedBind::Device { .. } => {},
            }
        }

        if let Some(bundle) = bundle.as_deref() {
            self.bind_bundle(bundle, &mut bindings, &mut trees)?;
        }
        if let Some(rights) = account_rights {
            self.bind_temp(rights, &mut bindings, &mut trees)?;
        }
        if dynamic && plan.root.is_none() {
            match trees.iter().find(|(tree, _)| within(LIBRARIES, tree)) {
                Some((_, rights)) if rights.contains(LIBRARY_RIGHTS) => {},
                Some((tree, _)) => {
                    return Err(Error::access_denied(format!(
                        "'{label}' is dynamically linked, but {tree} is bound without execute, so it can't load {LIBRARIES}"
                    )));
                },
                None => {
                    let source = issue::export(self.volumes.root().handle.id(), &self.view, LIBRARIES, LIBRARY_RIGHTS)?;
                    bindings.push(Binding { at: AbsPath::new(LIBRARIES)?, source });
                    trees.push((LIBRARIES.into(), LIBRARY_RIGHTS));
                },
            }
        }

        for bind in &plan.binds {
            let binding = match bind {
                PlannedBind::Device { name, at, rights } => boot::device_binding(&self.view, name, at, *rights)?,
                PlannedBind::Tree { path, at, rights } if path != at => {
                    trees.push((at.clone(), *rights));
                    Binding { at: AbsPath::new(at)?, source: boot::export_tree(&self.view, path, *rights)? }
                },
                _ => continue,
            };
            let at = binding.at.as_str();
            if let Some(clash) = bindings.iter().find(|b| within(at, b.at.as_str()) || within(b.at.as_str(), at)) {
                return Err(Error::invalid_argument(format!("the binding at {at} overlaps the one at {}", clash.at.as_str())));
            }
            bindings.push(binding);
        }

        let view = match plan.root {
            Some(_) => {
                let (Some(root), Some(cwd)) = (inputs.root, inputs.cwd) else {
                    return Err(Error::invalid_argument(format!("'{}' inherits its view and needs a caller", label)));
                };
                View::Inherit { root, cwd }
            },
            None => {
                let (cwd, cwd_below) = place_caller(plan.cwd, inputs.cwd, inputs.designated, &mut trees, &mut bindings)?;
                View::Build { bindings, cwd, cwd_below }
            },
        };

        Ok(ChildSpec {
            name,
            exec_path,
            image,
            identity: self.account.identity,
            pool: boot::create_pool(self.caps.memory, APP_MEMORY)?,
            view,
            slots,
            stdio: Stdio { source: inputs.source, sink: inputs.sink, report: inputs.report },
            args: inputs.args,
            env,
            suspended: true,
            task_group: inputs.task_group,
        })
    }

    /// launch with dawn's own stdio and nothing from a caller, used for gloam
    pub fn launch_local(&self, name: &str, log: &Arc<SystemLog>) -> Result<Process, Error> {
        let prepared = self.prepare(name)?;
        if prepared.plan.accepts.iter().any(|accept| !accept.optional) {
            return Err(Error::invalid_argument(format!("'{name}' requires caller-supplied capabilities")));
        }
        let inputs = Inputs {
            source: Owned::duplicate(env::source(), R::READ)?,
            sink: Owned::duplicate(env::sink(), R::WRITE)?,
            report: Some(report_to_log(name, log.clone())?),
            root: None,
            cwd: None,
            offered: Vec::new(),
            args: Vec::new(),
            designated: Vec::new(),
            task_group: None,
        };
        let process = construct(self.caps.procman, self.realize(prepared, inputs)?)?;
        if let Err(error) = process.resume() {
            let _ = process.send_kill();
            return Err(error);
        }
        Ok(process)
    }

    /// bind the volume read-only at its own paths, plus /Volumes/Root and /Services
    /// bindings can't nest, so along the path to 'keep' (the account root) the expansion
    /// goes a level deeper and leaves 'keep' itself for the account binding
    fn bind_system(&self, rights: R, keep: &[&str], bindings: &mut Vec<Binding>, trees: &mut Vec<(String, R)>) -> Result<(), Error> {
        self.expand_volume("", keep, rights, bindings, trees)?;

        let alias = issue::export(self.volumes.root().handle.id(), &self.view, "/", rights)?;
        bindings.push(Binding { at: AbsPath::new("/Volumes/Root")?, source: alias });
        trees.push(("/Volumes/Root".into(), rights));

        let (here, below) = (R::TRAVERSE | R::LIST, R::READ);
        let services = Owned::new(vsys::sys_duplicate(self.caps.services_tree, here, below)?);
        bindings.push(Binding { at: AbsPath::new("/Services")?, source: BindingSource::Tree { grant: services, here, below } });
        trees.push(("/Services".into(), below));

        let (here, below) = (R::TRAVERSE | R::LIST, R::READ | R::WRITE);
        let devices = Owned::new(vsys::sys_duplicate(self.caps.devices_tree, here, below)?);
        bindings.push(Binding { at: AbsPath::new("/Devices")?, source: BindingSource::Tree { grant: devices, here, below } });
        trees.push(("/Devices".into(), below));

        Ok(())
    }

    fn expand_volume(
        &self,
        dir: &str,
        keep: &[&str],
        rights: R,
        bindings: &mut Vec<Binding>,
        trees: &mut Vec<(String, R)>,
    ) -> Result<(), Error> {
        let source = if dir.is_empty() { String::from("/Volumes/Root") } else { format!("/Volumes/Root{dir}") };
        let listing = Dir::from_handle(open_directory_from(
            &Path::new(&source),
            self.view.handle(),
            HandleID::NONE,
            R::TRAVERSE | R::LIST,
            R::new(),
        )?);

        for entry in listing.list()? {
            let entry = entry?;
            if entry.name == "lost+found" || !matches!(entry.kind, EntryKind::Directory) {
                continue;
            }
            let path = format!("{dir}/{}", entry.name);
            if keep.contains(&path.as_str()) {
                continue;
            }
            if keep.iter().any(|keep| within(keep, &path)) {
                self.expand_volume(&path, keep, rights, bindings, trees)?;
                continue;
            }
            match issue::export(self.volumes.root().handle.id(), &self.view, &path, rights) {
                Ok(source) => {
                    bindings.push(Binding { at: AbsPath::new(&path)?, source });
                    trees.push((path, rights));
                },
                // not readable as this user, leave it out
                Err(error) if error.kind == ErrorKind::AccessDenied => {},
                Err(error) => return Err(error.context(format_args!("exporting '{path}'"))),
            }
        }
        Ok(())
    }

    fn read(&self, path: &str) -> Result<String, Error> {
        let path = format!("/Volumes/Root{path}");
        File::from_handle(resolve_from(&Path::new(&path), self.view.handle(), HandleID::NONE, R::READ)?).read_to_string()
    }

    fn system_capability(&self, tag: CapabilityID, rights: R) -> Result<Owned, Error> {
        let handle = match tag {
            CAP_FRAMEBUFFER => vsys::sys_duplicate(self.caps.framebuffer, rights, R::new())?,
            CAP_PROCMAN => vsys::sys_duplicate(self.caps.procman, rights, R::new())?,
            CAP_SPAWN => vsys::sys_duplicate(self.caps.procman, rights, R::new())?,
            other => return Err(Error::unsupported_operation(format!("Dawn cannot supply capability {other:?}"))),
        };
        Ok(Owned::new(handle))
    }

    fn image(&self, image: Owned) -> Result<Image, Error> {
        let file = ManuallyDrop::new(File::from_handle(image.id()));
        match elf::interpreter(&file)? {
            None => Ok(Image::Static(image)),
            Some(path) if path == INTERPRETER => {
                let source = format!("/Volumes/Root{INTERPRETER}");
                let interpreter = Owned::new(resolve_from(&Path::new(&source), self.view.handle(), HandleID::NONE, R::READ | R::EXECUTE)?);
                Ok(Image::Dynamic { image, interpreter })
            },
            Some(path) => Err(Error::access_denied(format!("asks for interpreter '{path}', only {INTERPRETER} is allowed"))),
        }
    }

    fn environment(&self, label: &str, dynamic: bool) -> Result<Vec<(String, String)>, Error> {
        let mut env = if dynamic { self.posix_environment(label)? } else { Vec::new() };
        env.retain(|(name, _)| !name.starts_with("LD_") && !matches!(name.as_str(), "HOME" | "USER" | "LOGNAME"));
        env.push(("HOME".into(), self.account.home.clone()));
        env.push(("USER".into(), self.account.name.clone()));
        env.push(("LOGNAME".into(), self.account.name.clone()));
        Ok(env)
    }

    fn posix_environment(&self, app_id: &str) -> Result<Vec<(String, String)>, Error> {
        let config = format!("{}/Config", self.account.root);
        let rights = R::TRAVERSE | R::LIST | R::READ;
        let source = match issue::export(self.volumes.root().handle.id(), &self.view, &config, rights) {
            Ok(source) => source,
            Err(error) if error.kind == ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error),
        };

        let (session, child) = Socket::new_pair()?;
        let image = Owned::new(resolve_from(&Path::new(POSIXER), self.view.handle(), HandleID::NONE, R::READ | R::EXECUTE)?);
        let spec = ChildSpec {
            name: "posixer".into(),
            exec_path: None,
            image: Image::Static(image),
            identity: self.account.identity,
            pool: boot::create_pool(self.caps.memory, POSIXER_MEMORY)?,
            view: View::Build {
                bindings: vec![Binding { at: AbsPath::new("/Config")?, source }],
                cwd: AbsPath::new("/")?,
                cwd_below: R::new(),
            },
            slots: Vec::new(),
            stdio: Stdio {
                source: Owned::duplicate(child.handle(), R::READ)?,
                sink: Owned::duplicate(child.handle(), R::WRITE)?,
                report: None,
            },
            args: Vec::new(),
            env: Vec::new(),
            suspended: false,
            task_group: None,
        };
        let helper = construct(self.caps.procman, spec)?;
        drop(child);

        let result = launch_adapter::environment(&session, app_id);
        if result.is_err() {
            let _ = helper.send_kill();
        }
        result.map_err(|error| error.context("reading the POSIX environment"))
    }

    fn bind_bundle(&self, bundle: &str, bindings: &mut Vec<Binding>, trees: &mut Vec<(String, R)>) -> Result<(), Error> {
        let at = AbsPath::new(bundle)?;

        // an existing tree at its original location may already
        // provide access to the application's bundle
        if let Some((tree, rights)) = trees.iter().find(|(tree, _)| within(bundle, tree)) {
            if !rights.contains(R::TRAVERSE | R::READ) {
                return Err(Error::access_denied(format!("cannot access bundle '{bundle}' through '{tree}'")));
            }
            return Ok(());
        }

        // Namespace bindings cannot nest.
        if let Some(clash) = bindings.iter().find(|binding| {
            let path = binding.at.as_str();
            within(bundle, path) || within(path, bundle)
        }) {
            return Err(Error::invalid_argument(format!("bundle '{bundle}' overlaps binding '{}'", clash.at.as_str())));
        }

        let source = issue::export(self.volumes.root().handle.id(), &self.view, bundle, BUNDLE_RIGHTS)?;
        bindings.push(Binding { at, source });
        trees.push((bundle.into(), BUNDLE_RIGHTS));
        Ok(())
    }


    fn bind_temp(&self, account_rights: R, bindings: &mut Vec<Binding>, trees: &mut Vec<(String, R)>) -> Result<(), Error> {
        let rights = account_rights & TEMP_RIGHTS;
        if !rights.contains(R::TRAVERSE) { return Ok(()) };

        let at = AbsPath::new("/tmp")?;
        if let Some(clash) = bindings.iter().find(|binding| {
            let path = binding.at.as_str();
            within("/tmp", path) || within(path, "/tmp")
        }) {
            return Err(Error::invalid_argument(format!("temporary directory overlaps binding '{}'", clash.at.as_str())));
        }

        let path = format!("{}/Temp", self.account.root);
        let source = issue::export(self.volumes.root().handle.id(), &self.view, &path, rights)?;
        bindings.push(Binding { at, source });
        trees.push(("/tmp".into(), rights));
        Ok(())
    }
}

/// designated paths inside a tree the child already has are skipped (that tree covers them)
/// designated paths that would nest with another binding are skipped
/// designated names that don't exist yet become create slots
/// a cwd that isn't delegated or inside a tree is an empty directory at the same path
fn place_caller(
    ceiling: R,
    cwd: Option<Granted>,
    designated: Vec<Designation>,
    trees: &mut Vec<(String, R)>,
    bindings: &mut Vec<Binding>,
) -> Result<(AbsPath, R), Error> {
    let covered = |path: &str, trees: &[(String, R)]| trees.iter().any(|(tree, _)| within(path, tree));
    let overlaps = |path: &str, bindings: &[Binding]| {
        bindings.iter().any(|binding| within(binding.at.as_str(), path) || within(path, binding.at.as_str()))
    };

    // decide the cwd first, so designated paths don't take its place
    let cwd = match cwd {
        Some(granted) => {
            // borrow the handle for viewpath, `granted` still owns it
            let path = ManuallyDrop::new(Dir::from_handle(granted.handle.id())).view_path()?;
            let delegate = !granted.below.is_empty() && !covered(&path, trees) && !overlaps(&path, bindings);
            Some((path, granted, delegate))
        },
        None => None,
    };
    let delegated = cwd.as_ref().filter(|(_, _, delegate)| *delegate).map(|(path, granted, _)| (path.clone(), granted.below));

    // parents first, so a designated directory covers designated paths beneath it
    for Designation { at, granted, creatable, explicit } in designated {
        let path = at.as_str();
        let clashes_with_cwd = delegated.as_ref().is_some_and(|(cwd, _)| within(path, cwd) || within(cwd, path));
        if clashes_with_cwd || covered(path, trees) || overlaps(path, bindings) {
            // bindings can't nest. that's fine when what's already there covers the grant
            if explicit {
                let held = trees.iter().chain(delegated.as_ref()).find(|(tree, _)| within(path, tree)).map(|(_, below)| *below);
                if !held.is_some_and(|held| held.contains(granted.rights | granted.below)) {
                    return Err(Error::access_denied(format!(
                        "cannot grant {path}: the app already holds something there with fewer rights"
                    )));
                }
            }
            continue;
        }
        let source = if creatable {
            boot::export_slot(&granted.handle, granted.below)?
        } else if granted.rights.contains(R::TRAVERSE) {
            trees.push((path.into(), granted.below));
            boot::export_dir(&granted.handle, granted.rights, granted.below)?
        } else {
            BindingSource::Object { rights: granted.rights, handle: granted.handle }
        };
        bindings.push(Binding { at, source });
    }

    let root = || Ok((AbsPath::new("/")?, R::new()));
    let Some((path, granted, delegate)) = cwd else { return root() };
    let at = AbsPath::new(&path)?;
    if delegate {
        let below = granted.below;
        bindings.push(Binding { at: at.clone(), source: boot::export_dir(&granted.handle, cwd_rights(below), below)? });
        return Ok((at, below));
    }
    if let Some((_, rights)) = trees.iter().find(|(tree, _)| within(&path, tree)) {
        return Ok((at, ceiling & *rights));
    }
    // a binding at or above the cwd that isn't a tree (an object or slot) can't hold a directory
    if path == "/" || bindings.iter().any(|binding| within(&path, binding.at.as_str())) {
        return root();
    }
    // otherwise the cwd is an empty directory at the caller's path, so relative paths (`..`
    // included) resolve the way they did for the caller. bindings beneath it merge with it
    bindings.push(Binding { at: at.clone(), source: BindingSource::Directory });
    Ok((at, R::new()))
}

fn within(path: &str, root: &str) -> bool {
    root == "/" || path == root || (path.starts_with(root) && path.as_bytes().get(root.len()) == Some(&b'/'))
}

fn report_to_log(name: &str, log: Arc<SystemLog>) -> Result<Owned, Error> {
    let (reader, writer) = Socket::new_packet_pipe()?;
    let name = String::from(name);
    vrt::thread::spawn(move || {
        let mut packets = PacketReader::<{ MAX_FRAME_BODY as usize }>::new(REPORT_PACKET_LIMIT);
        while let Ok(Some(packet)) = packets.read_packet(&reader) {
            let text = String::from_utf8_lossy(&packet.payload);
            for line in text.lines().filter(|line| !line.trim().is_empty()) {
                let _ = log.write_string(format!("{name}: {line}"));
            }
        }
    })
    .map_err(Error::from)?;
    Owned::duplicate(writer.handle(), R::WRITE)?.ok_or_else(|| Error::invalid_argument("report pipe has no writer".into()))
}
