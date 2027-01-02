use std::collections::BTreeMap;
use std::fs::{
    Dir,
    File,
};
use std::os::vespertine::prelude::*;
use std::sync::{Arc, OnceLock};
use std::sync::nonpoison::Mutex;

use vconfig::manifest::{
    parse_manifest,
    validate_component,
};
use vconfig::policy::parse_policy;
use vconfig::programs::{
    SystemProgram, bundle_name, bundle_path, parse_program,
};
use vespertine_abi::packet::MAX_FRAME_BODY;
use vespertine_abi::tag::*;
use vespertine_abi::{
    AccessRights as R,
    CapabilityID,
    Delegation,
    STAT_DEVICE_EXT2,
};
use vstd::Process;
use vstd::exec::Namespace;
use vstd::fs::{
    open_directory_from,
    view_path,
};
use vstd::launch_adapter::AdapterClient;
use vstd::launcher::cwd_rights;
use vstd::log::SystemLog;
use vstd::packet::PacketReader;
use vstd::prelude::*;
use vstd::vreg::{
    ResolvedApplication,
    VRegistryClient,
};
use vsys::sys_duplicate;

use crate::boot::{
    self, BootCaps, create_pool,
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
use crate::{drivers, elf};
use crate::handle::Owned;
use crate::issue::{
    self,
    Account,
    Identity,
};
use crate::plan::{
    self,
    LaunchPlan,
    PlannedBind,
    Root,
    config_error,
};
use crate::session::LaunchAuthority;

const MIB: usize = 1024 * 1024;
const APP_MEMORY: usize = 2 * 1024 * MIB;

const UNBUNDLED_POLICY: &str = "/System/Policy/Unbundled.toml";

const REPORT_PACKET_LIMIT: usize = 64 * 1024;

const INTERPRETER: &str = "/System/Libraries/ld.so";
const LIBRARIES: &str = "/System/Libraries";
const LIBRARY_RIGHTS: R = R::TRAVERSE.union(R::LIST).union(R::READ).union(R::EXECUTE);
const BUNDLE_RIGHTS: R = R::TRAVERSE.union(R::LIST).union(R::READ).union(R::EXECUTE);

struct Adapter {
    process: Process,
    client: AdapterClient,
}

type AdapterSlot = Arc<Mutex<Option<Adapter>>>;

pub struct Adapters {
    sessions: Mutex<BTreeMap<String, AdapterSlot>>,
}

impl Default for Adapters {
    fn default() -> Self { Self { sessions: Mutex::new(BTreeMap::new()) } }
}

pub struct Launcher {
    pub adapters: Adapters,
    pub log: Arc<SystemLog>,
    pub caps: BootCaps,
    pub view: Arc<Namespace>,
    pub root: Arc<OnceLock<Owned>>,
    pub service_control: Arc<Owned>,
    /// whose apps this launches. without one it launches system programs
    pub account: Option<Account>,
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
    pub invocation_name: String,
    pub adapter_data: Vec<u8>,
    pub startup: Vec<u8>,
    pub runtime: String,
    pub caught: vespertine_abi::ProcSignalSet,
}

pub struct Designation {
    pub at: AbsPath,
    pub granted: Granted,
    pub creatable: bool,
    pub explicit: bool,
}

pub enum Program {
    App { app: ResolvedApplication, image: Option<Owned> },
    File { name: String, image: Owned, path: Option<AbsPath> },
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
    pub memory: usize,
}

impl Launcher {
    pub fn for_account(&self, account: Account) -> Self {
        Self {
            adapters: Adapters::default(),
            log: self.log.clone(),
            caps: self.caps,
            view: self.view.clone(),
            root: self.root.clone(),
            service_control: self.service_control.clone(),
            account: Some(account),
        }
    }

    pub fn identity(&self) -> Identity { self.account.as_ref().map_or(issue::system(), |account| account.identity) }

    fn account(&self) -> Result<&Account, Error> {
        self.account.as_ref().ok_or_else(|| Error::access_denied("a system launcher only starts system programs".into()))
    }

    pub fn view(&self) -> &Namespace { &self.view }

    fn volume(&self) -> Result<HandleID, Error> {
        self.root.get().map(Owned::id).ok_or_else(|| Error::not_found("the system volume is not attached".into()))
    }

    fn system_program(&self, bundle: &str) -> Result<(String, SystemProgram, Owned), Error> {
        let bundle = AbsPath::new(bundle)?;
        let bundle = bundle.as_str();
        let name = bundle_name(bundle).ok_or_else(|| Error::invalid_argument(format!("'{bundle}' is not a system bundle")))?;
        validate_component(name, "program name").map_err(config_error)?;
        let path = format!("{bundle}/manifest.toml");
        let (tree, manifest) = match boot::read_file(self.view(), &format!("/Boot{path}")) {
            Err(error) if error.kind == ErrorKind::NotFound => ("/Volumes/Root", self.read(&path)?),
            manifest => ("/Boot", manifest?),
        };
        let program = parse_program(&manifest, &path).map_err(config_error)?;
        let image = Owned::open(self.view(), &format!("{tree}{bundle}/bin/{}", program.binary), R::READ | R::EXECUTE)?;
        Ok((name.into(), program, image))
    }

    fn prepare_program(&self, bundle: &str, caller: Option<&LaunchPlan>) -> Result<Prepared, Error> {
        let (name, SystemProgram { memory, grants, .. }, image) = self.system_program(bundle)?;
        let plan = plan::plan_grants(&grants, &grants, caller, None)?;
        Ok(Prepared { program: Program::File { name, image, path: None }, plan, memory })
    }

    fn prepare_named(&self, name: &str, caller: Option<&LaunchPlan>) -> Result<Prepared, Error> {
        if self.account.is_none() {
            return self.prepare_program(&bundle_path(name), caller);
        }
        validate_component(name, "program name").map_err(config_error)?;
        let app = VRegistryClient::connect_from(self.view().handle(), HandleID::NONE)?.resolve(name)?;
        self.prepare_app(app, None, caller)
    }

    fn application(&self, id: &str, entrypoint: Option<&str>) -> Result<ResolvedApplication, Error> {
        let app = VRegistryClient::connect_from(self.view().handle(), HandleID::NONE)?.resolve_app(id, entrypoint)?;
        if app.app_id != id || entrypoint.is_some_and(|entry| entry != app.entrypoint) {
            return Err(Error::access_denied("registry returned a different launch target".into()));
        }
        Ok(app)
    }

    pub fn prepare_application(&self, id: &str, entrypoint: Option<&str>, caller: Option<&LaunchPlan>) -> Result<Prepared, Error> {
        if self.account.is_none() {
            return self.prepare_program(id, caller);
        }
        self.prepare_app(self.application(id, entrypoint)?, None, caller)
    }

    pub fn prepare_spawn(
        &self,
        name: &str,
        entrypoint: Option<&str>,
        image: Option<Owned>,
        path: Option<String>,
    ) -> Result<Prepared, Error> {
        self.account()?;
        let program = if let Some(image) = image {
            validate_component(name, "program name").map_err(config_error)?;
            Program::File { name: name.into(), image, path: path.map(AbsPath::new).transpose()? }
        } else {
            let app = self.application(name, entrypoint)?;
            validate_component(&app.binary, "application binary").map_err(config_error)?;
            Program::App { app, image: None }
        };
        let plan =
            LaunchPlan { root: Root::Spawn, binds: Vec::new(), accepts: Vec::new(), cwd: R::new(), arguments: R::new(), run: R::new() };
        Ok(Prepared { program, plan, memory: APP_MEMORY })
    }

    pub fn prepare_file(
        &self,
        name: &str,
        image: Owned,
        caller: Option<&LaunchPlan>,
        bundle_only: bool,
    ) -> Result<Option<Prepared>, Error> {
        let account = self.account()?;
        validate_component(name, "program name").map_err(config_error)?;
        if let Some(app) = self.owning_app(name, &image)? {
            return self.prepare_app(app, Some(image), caller).map(Some);
        }
        if bundle_only {
            return Ok(None);
        };
        let policy = match self.read(UNBUNDLED_POLICY) {
            Err(error) if error.kind == ErrorKind::NotFound => {
                return Err(Error::access_denied("no launch policy for programs outside a bundle".into()));
            },
            text => parse_policy(&text?, UNBUNDLED_POLICY).map_err(config_error)?,
        };
        if policy.app != "unbundled" {
            return Err(Error::invalid_argument(format!("{UNBUNDLED_POLICY} must say app = \"unbundled\"")));
        }
        if policy.grants.binds.iter().any(|rule| rule.independent || rule.capability.as_deref() == Some("launch-unrestricted")) {
            return Err(Error::access_denied("independent and unrestricted grants require a bundle manifest".into()));
        }
        let plan = plan::plan_grants(&policy.grants, &policy.grants, caller, Some(account))?;
        Ok(Some(Prepared { plan, program: Program::File { name: name.into(), image, path: None }, memory: APP_MEMORY }))
    }

    fn prepare_app(&self, app: ResolvedApplication, image: Option<Owned>, caller: Option<&LaunchPlan>) -> Result<Prepared, Error> {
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

        let plan = plan::plan(&manifest, &policy, caller, Some(self.account()?))?;
        if plan.binds.iter().any(|bind| matches!(bind, PlannedBind::Capability { spec, .. } if spec.name == "launch-unrestricted")) {
            let path = format!("{}/bin/{}", app.bundle, app.binary);
            if caller.is_some() ||
                image.is_some() ||
                policy.launcher_image.as_deref() != Some(path.as_str()) ||
                !manifest.entrypoints.values().any(|entry| entry.binary == app.binary)
            {
                return Err(Error::access_denied("unrestricted launcher requires a trusted installed entrypoint".into()));
            }
        }
        Ok(Prepared { plan, program: Program::App { app, image }, memory: APP_MEMORY })
    }

    fn owning_app(&self, name: &str, image: &Owned) -> Result<Option<ResolvedApplication>, Error> {
        let app = match VRegistryClient::connect_from(self.view().handle(), HandleID::NONE)?.resolve(name) {
            Ok(app) => app,
            Err(error) if error.kind == ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        validate_component(&app.binary, "application binary").map_err(config_error)?;

        let path = format!("/Volumes/Root{}/bin/{}", app.bundle, app.binary);
        let bundled = match Owned::open(self.view(), &path, R::READ) {
            Ok(handle) => handle,
            Err(error) if error.kind == ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        let (ours, theirs) = (bundled.stat()?, image.stat()?);
        let same = ours.device == STAT_DEVICE_EXT2 && theirs.device == ours.device && theirs.inode == ours.inode;
        Ok(same.then_some(app))
    }

    pub fn realize(self: &Arc<Self>, prepared: Prepared, mut inputs: Inputs) -> Result<ChildSpec, Error> {
        let Prepared { program, plan, memory } = prepared;
        let label = String::from(program.label());
        let (name, image, exec_path, bundle) = match program {
            Program::App { app, image } => {
                let exec_path = AbsPath::new(format!("{}/bin/{}", app.bundle, app.binary))?;
                let image = match image {
                    Some(image) => image,
                    None => {
                        let path = format!("/Volumes/Root{}", exec_path.as_str());
                        Owned::open(self.view(), &path, R::READ | R::EXECUTE)?
                    },
                };
                (app.binary, image, Some(exec_path), Some(app.bundle))
            },
            Program::File { name, image, path } => (name, image, path, None),
        };
        let bundle = bundle.filter(|_| matches!(plan.root, Root::Build));
        let (image, runtime) = self.image(image)?;
        if !inputs.runtime.is_empty() && runtime.as_deref() != Some(inputs.runtime.as_str()) {
            inputs.adapter_data.clear();
            inputs.startup.clear();
            inputs.caught = vespertine_abi::ProcSignalSet::EMPTY;
        }
        let dynamic = matches!(image, Image::Dynamic { .. });
        let image_env = if let Some(runtime) = runtime {
            validate_component(&runtime, "runtime").map_err(config_error)?;
            let policy = self.read(&format!("/System/Policy/Adapters/{runtime}.conf"))?;
            let helper = policy.trim();
            validate_component(helper, "launch adapter").map_err(config_error)?;
            self.adapt(helper, &label, &inputs.adapter_data)?
        } else if inputs.adapter_data.is_empty() {
            Vec::new()
        } else {
            return Err(Error::invalid_argument("image has no launch adapter".into()));
        };
        let mut bindings = Vec::new();
        let mut slots = inputs.offered;
        let mut trees: Vec<(String, R)> = Vec::new();
        let account_rights = plan.binds.iter().find_map(|bind| match bind {
            PlannedBind::Account { rights } => Some(*rights),
            _ => None,
        });

        for bind in &plan.binds {
            match bind {
                PlannedBind::Capability { spec, .. } if matches!(spec.name, "launch" | "launch-unrestricted") => {},
                PlannedBind::Capability { spec, delegation, .. } if spec.name == "spawn" => {
                    slots.push(crate::session::endpoint(self.clone(), LaunchAuthority::Spawn, *delegation)?);
                },
                PlannedBind::Capability { spec, delegation, .. } => {
                    for &(tag, rights) in spec.slots {
                        slots.push(Slot {
                            tag,
                            rights,
                            handle: self.system_capability(tag, rights)?,
                            descendant_rights: R::new(),
                            delegation: *delegation,
                        })
                    }
                },
                PlannedBind::Tree { path, at, rights, scope } if path == at => {
                    bindings.push(Binding {
                        at: AbsPath::new(path)?,
                        source: boot::export_tree(self.view(), path, *rights)?,
                        delegation: scope.delegation(),
                    });
                    trees.push((path.clone(), *rights));
                },
                PlannedBind::Home { rights } => {
                    let account = self.account()?;
                    let source = issue::export_home(self.volume()?, self.view(), account, *rights)?;
                    bindings.push(Binding { delegation: Delegation::Inheritable, at: AbsPath::new(&account.home)?, source });
                    trees.push((account.home.clone(), *rights));
                },
                PlannedBind::System { rights } => {
                    let mut keep = Vec::new();
                    if account_rights.is_some() {
                        keep.push(self.account()?.root.as_str());
                    }
                    if dynamic {
                        keep.push(LIBRARIES);
                    }
                    self.bind_system(*rights, &keep, &mut bindings, &mut trees)?;
                },
                PlannedBind::Account { rights } => {
                    let root = &self.account()?.root;
                    let source = issue::export(self.volume()?, self.view(), root, *rights)?;
                    bindings.push(Binding { delegation: Delegation::Inheritable, at: AbsPath::new(root)?, source });
                    trees.push((root.clone(), *rights));
                },
                PlannedBind::Service(name) => {
                    bindings.push(boot::service_binding(self.view(), name)?);
                },
                PlannedBind::Tree { .. } | PlannedBind::Device { .. } => {},
            }
        }

        if let Some(bundle) = bundle.as_deref() {
            self.bind_bundle(bundle, &mut bindings, &mut trees)?;
        }
        if dynamic && matches!(plan.root, Root::Build) {
            match trees.iter().find(|(tree, _)| within(LIBRARIES, tree)) {
                Some((_, rights)) if rights.contains(LIBRARY_RIGHTS) => {},
                Some((tree, _)) => {
                    return Err(Error::access_denied(format!(
                        "'{label}' is dynamically linked, but {tree} is bound without execute, so it can't load {LIBRARIES}"
                    )));
                },
                None => {
                    let source = issue::export(self.volume()?, self.view(), LIBRARIES, LIBRARY_RIGHTS)?;
                    bindings.push(Binding { delegation: Delegation::Inheritable, at: AbsPath::new(LIBRARIES)?, source });
                    trees.push((LIBRARIES.into(), LIBRARY_RIGHTS));
                },
            }
        }

        for bind in &plan.binds {
            let binding = match bind {
                PlannedBind::Device { name, at, rights } => boot::device_binding(self.view(), name, at, *rights)?,
                PlannedBind::Tree { path, at, rights, scope } if path != at => {
                    trees.push((at.clone(), *rights));
                    Binding { at: AbsPath::new(at)?, source: boot::export_tree(self.view(), path, *rights)?, delegation: scope.delegation() }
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
            Root::Spawn | Root::Inherit(_) => {
                let (Some(root), Some(cwd)) = (inputs.root, inputs.cwd) else {
                    return Err(Error::invalid_argument(format!("'{}' inherits its view and needs a caller", label)));
                };
                View::Inherit { root, cwd }
            },
            Root::Build => {
                let (cwd, cwd_below) = place_caller(plan.cwd, inputs.cwd, inputs.designated, &mut trees, &mut bindings)?;
                View::Build { bindings, cwd, cwd_below }
            },
        };

        let launcher = plan.binds.iter().find_map(|bind| match bind {
            PlannedBind::Capability { spec, .. } if spec.name == "launch-unrestricted" => Some((true, Delegation::Local)),
            PlannedBind::Capability { spec, delegation, .. } if spec.name == "launch" => Some((false, *delegation)),
            _ => None,
        });
        if let Some((unrestricted, delegation)) = launcher {
            let authority = if unrestricted { LaunchAuthority::Launch(None) } else { LaunchAuthority::Launch(Some(Arc::new(plan))) };
            slots.push(crate::session::endpoint(self.clone(), authority, delegation)?);
        }

        Ok(ChildSpec {
            name,
            exec_path,
            image,
            identity: self.identity(),
            pool: create_pool(self.caps.memory, memory)?,
            view,
            slots,
            stdio: Stdio { source: inputs.source, sink: inputs.sink, report: inputs.report },
            invocation_name: inputs.invocation_name,
            args: inputs.args,
            image_env,
            startup: inputs.startup,
            caught: inputs.caught,
            suspended: true,
            task_group: inputs.task_group,
        })
    }

    pub fn launch_local(self: &Arc<Self>, name: &str, offered: Vec<Slot>) -> Result<Process, Error> {
        let prepared = self.prepare_named(name, None)?;
        let supplied = |tag| offered.iter().any(|slot| slot.tag == tag);
        if prepared.plan.accepts.iter().any(|accept| !accept.optional && !accept.spec.slots.iter().all(|&(tag, _)| supplied(tag))) {
            return Err(Error::invalid_argument(format!("'{name}' requires caller-supplied capabilities")));
        }
        let report = match &self.account {
            Some(_) => Some(report_to_log(name, self.log.clone())?),
            None => Owned::duplicate(env::report(), R::WRITE)?,
        };
        let inputs = Inputs {
            source: Owned::duplicate(env::source(), R::READ)?,
            sink: Owned::duplicate(env::sink(), R::WRITE)?,
            report,
            root: None,
            cwd: None,
            offered,
            invocation_name: name.into(),
            adapter_data: Vec::new(),
            runtime: String::new(),
            startup: Vec::new(),
            caught: vespertine_abi::ProcSignalSet::EMPTY,
            args: Vec::new(),
            designated: Vec::new(),
            task_group: None,
        };
        let process = construct(self.caps.procman, self.realize(prepared, inputs)?)?;
        if let Err(error) = process.resume() {
            let _ = process.send_kill();
            return Err(error.into());
        }
        Ok(process)
    }

    fn bind_system(&self, rights: R, keep: &[&str], bindings: &mut Vec<Binding>, trees: &mut Vec<(String, R)>) -> Result<(), Error> {
        self.expand_volume("", keep, rights, bindings, trees)?;

        let here = R::TRAVERSE | R::LIST;
        let volumes = Owned::new(vsys::sys_duplicate(self.caps.volumes_tree, here, rights)?);
        bindings.push(Binding {
            delegation: Delegation::Inheritable,
            at: AbsPath::new("/Volumes")?,
            source: BindingSource::Tree { grant: volumes, here, below: rights },
        });
        trees.push(("/Volumes".into(), rights));

        let (here, below) = (R::TRAVERSE | R::LIST, R::READ | R::WRITE);
        let services = Owned::new(vsys::sys_duplicate(self.caps.services_tree, here, below)?);
        bindings.push(Binding {
            delegation: Delegation::Inheritable,
            at: AbsPath::new("/Services")?,
            source: BindingSource::Tree { grant: services, here, below },
        });
        trees.push(("/Services".into(), below));

        let (here, below) = (R::TRAVERSE | R::LIST, R::TRAVERSE | R::LIST | R::READ | R::WRITE);
        let devices = Owned::new(vsys::sys_duplicate(self.caps.devices_tree, here, below)?);
        bindings.push(Binding {
            delegation: Delegation::Inheritable,
            at: AbsPath::new("/Devices")?,
            source: BindingSource::Tree { grant: devices, here, below },
        });
        trees.push(("/Devices".into(), below));

        let (here, below) = (R::TRAVERSE | R::LIST, rights & boot::BOOT_FILES);
        let boot_files = Owned::new(vsys::sys_duplicate(self.caps.boot_files, here, below)?);
        bindings.push(Binding {
            delegation: Delegation::Inheritable,
            at: AbsPath::new("/Boot")?,
            source: BindingSource::Tree { grant: boot_files, here, below },
        });
        trees.push(("/Boot".into(), below));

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
        let listing = Owned::new(open_directory_from(&source, self.view().handle(), HandleID::NONE, R::TRAVERSE | R::LIST, R::new())?);

        for entry in Dir::from(listing).read_dir()? {
            let entry = entry?;
            let name = entry.file_name();
            if name == "lost+found" || !entry.is_dir()? {
                continue;
            }
            let path = format!("{dir}/{}", name.display());
            if keep.contains(&path.as_str()) {
                continue;
            }
            if keep.iter().any(|keep| within(keep, &path)) {
                self.expand_volume(&path, keep, rights, bindings, trees)?;
                continue;
            }
            match issue::export(self.volume()?, self.view(), &path, rights) {
                Ok(source) => {
                    bindings.push(Binding { delegation: Delegation::Inheritable, at: AbsPath::new(&path)?, source });
                    trees.push((path, rights));
                },
                // not readable as this user, leave it out
                Err(error) if error.kind == ErrorKind::AccessDenied => {},
                Err(error) => return Err(error.context(format_args!("exporting '{path}'"))),
            }
        }
        Ok(())
    }

    pub fn read(&self, path: &str) -> Result<String, Error> { boot::read_root(self.view(), path) }

    fn system_capability(&self, tag: CapabilityID, rights: R) -> Result<Owned, Error> {
        let handle = match tag {
            CAP_FRAMEBUFFER => vsys::sys_duplicate(self.caps.framebuffer, rights, R::new())?,
            CAP_PROCMAN => {
                if !(R::READ | R::LIST).contains(rights) {
                    return Err(Error::access_denied("cannot delegate process creation or view installation".into()));
                }
                sys_duplicate(self.caps.procman, rights, R::new())?
            },
            CAP_SERVICE_CONTROL => sys_duplicate(self.service_control.id(), rights, R::new())?,
            CAP_LOG_READER => sys_duplicate(self.caps.log, rights, R::new())?,
            CAP_SERVICE_PUBLISH => sys_duplicate(self.caps.service_publish, rights, R::new())?,
            CAP_BOOT_DEVICE_INVENTORY => sys_duplicate(self.caps.dev_inventory, rights, R::new())?,
            CAP_DRIVER_SOURCE => return drivers::source(self.view.clone(), self.root.clone(), self.log.clone()),
            CAP_VOLUME_PUBLISH => sys_duplicate(self.caps.volume_publish, rights, R::new())?,
            other => return Err(Error::unsupported_operation(format!("Dawn cannot supply capability {other:?}"))),
        };
        Ok(Owned::new(handle))
    }

    fn image(&self, image: Owned) -> Result<(Image, Option<String>), Error> {
        let file = File::from(image);
        let (interpreter, runtime) = elf::metadata(&file)?;
        let image = Owned::from(file);
        match interpreter {
            None => Ok((Image::Static(image), runtime)),
            Some(path) if path == INTERPRETER => {
                let source = format!("/Volumes/Root{INTERPRETER}");
                let interpreter = Owned::open(self.view(), &source, R::READ | R::EXECUTE)?;
                Ok((Image::Dynamic { image, interpreter }, runtime))
            },
            Some(path) => Err(Error::access_denied(format!("asks for interpreter '{path}', only {INTERPRETER} is allowed"))),
        }
    }

    fn adapt(&self, helper: &str, app_id: &str, data: &[u8]) -> Result<Vec<u8>, Error> {
        let account = self.account()?;
        let slot = {
            let mut sessions = self.adapters.sessions.lock();
            sessions.entry(helper.into()).or_insert_with(|| Arc::new(Mutex::new(None))).clone()
        };
        let mut session = slot.lock();
        let mut reused = session.is_some();
        loop {
            if session.is_none() {
                *session = Some(self.start_adapter(helper, account)?);
            }
            let adapter = session.as_mut().unwrap();
            match adapter.client.prepare(app_id, &account.name, &account.home, data) {
                Ok(env) => return Ok(env),
                // A rejected request leaves the protocol synchronized.
                Err(error) if error.kind == ErrorKind::Application => return Err(error),
                Err(error) => {
                    let _ = adapter.process.send_kill();
                    *session = None;
                    // A cached service may have exited between requests.
                    if reused && matches!(error.kind, ErrorKind::EndOfStream | ErrorKind::BrokenSocket) {
                        reused = false;
                        continue;
                    }
                    return Err(error.context(format_args!("launch adapter '{helper}'")));
                },
            }
        }
    }

    fn start_adapter(&self, helper: &str, account: &Account) -> Result<Adapter, Error> {
        let config = format!("{}/Config", account.root);
        let rights = R::TRAVERSE | R::LIST | R::READ;

        let source = match issue::export(self.volume()?, self.view(), &config, rights) {
            Ok(source) => source,
            Err(error) if error.kind == ErrorKind::NotFound => BindingSource::Directory,
            Err(error) => return Err(error),
        };
        let delegation = if matches!(&source, BindingSource::Directory) { Delegation::Inheritable } else { Delegation::Local };

        let (session, child) = Socket::new_pair()?;
        let (_, program, image) = self.system_program(&bundle_path(helper))?;

        let spec = ChildSpec {
            name: helper.into(),
            exec_path: None,
            image: Image::Static(image),
            identity: account.identity,
            pool: boot::create_pool(self.caps.memory, program.memory)?,
            view: View::Build {
                bindings: vec![Binding { at: AbsPath::new("/Config")?, source, delegation }],
                cwd: AbsPath::new("/")?,
                cwd_below: R::new(),
            },
            slots: Vec::new(),
            stdio: Stdio {
                source: Owned::duplicate(child.handle(), R::READ)?,
                sink: Owned::duplicate(child.handle(), R::WRITE)?,
                report: None,
            },
            invocation_name: helper.into(),
            args: Vec::new(),
            image_env: Vec::new(),
            startup: Vec::new(),
            caught: vespertine_abi::ProcSignalSet::EMPTY,
            suspended: false,
            task_group: None,
        };

        let process = construct(self.caps.procman, spec)?;
        Ok(Adapter { process, client: AdapterClient::new(session) })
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

        let source = issue::export(self.volume()?, self.view(), bundle, BUNDLE_RIGHTS)?;
        bindings.push(Binding { delegation: Delegation::Inheritable, at, source });
        trees.push((bundle.into(), BUNDLE_RIGHTS));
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
            let path = view_path(granted.handle.id())?;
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
        bindings.push(Binding { delegation: Delegation::Inheritable, at, source });
    }

    let root = || Ok((AbsPath::new("/")?, R::new()));
    let Some((path, granted, delegate)) = cwd else { return root() };
    let at = AbsPath::new(&path)?;
    if delegate {
        let below = granted.below;
        bindings.push(Binding {
            delegation: Delegation::Inheritable,
            at: at.clone(),
            source: boot::export_dir(&granted.handle, cwd_rights(below), below)?,
        });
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
    bindings.push(Binding { delegation: Delegation::Inheritable, at: at.clone(), source: BindingSource::Directory });
    Ok((at, R::new()))
}

fn within(path: &str, root: &str) -> bool {
    root == "/" || path == root || (path.starts_with(root) && path.as_bytes().get(root.len()) == Some(&b'/'))
}

fn report_to_log(name: &str, log: Arc<SystemLog>) -> Result<Owned, Error> {
    let (reader, writer) = Socket::new_packet_pipe()?;
    let name = String::from(name);
    std::thread::Builder::new()
        .stack_size(64 * 1024)
        .spawn(move || {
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
