use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use vespertine_abi::AccessRights;
use vespertine_abi::tag::{
    CAP_APP_TERM_REPLY,
    CAP_APP_TERM_REQUEST,
    CAP_TERM_CONNECT,
    is_attachment,
};
use std::thread::{self, JoinHandle};
use vstd::fs::{
    File,
    Path,
    resolve_from,
};
use vstd::launcher::{
    Designated,
    Launcher,
    MAX_DESIGNATED,
    designate,
    grant,
};
use vstd::portal::{
    accept_handle,
    offer_handle,
};
use vstd::socket::Socket;
use vstd::task_group::TaskGroup;
use vstd::vreg::VRegistryClient;
use vstd::{
    Error,
    ErrorKind,
    Exec,
    Process,
    Read,
    SuspendedProcess,
    Write,
    env,
};

use crate::error::{
    launch_error,
    pipeline_launch_error,
};
use crate::parser::ast::{
    BaseNode,
    CommandNode,
    Grant,
};
use crate::render::{
    render,
    render_report,
};
use crate::runtime::env::ShellContext;
use crate::sys::ShellResult;
use crate::terminal::{
    TerminalWriter,
    terminal_println,
};

fn open_job_input(group: &TaskGroup) -> Result<(Socket, Socket), Error> {
    let connector = env::capability(CAP_TERM_CONNECT).ok_or_else(|| Error::access_denied("terminal connector missing".into()))?;

    let id = vstd::portal::connect(connector.id, CAP_TERM_CONNECT, AccessRights::READ | AccessRights::WRITE)?;
    let session = Socket::from_handle(id);

    let mut bytes = [0u8; 8];
    session.read_exact(&mut bytes)?;
    let offer = u64::from_le_bytes(bytes) as usize;
    let reader = accept_handle(session.handle(), offer, AccessRights::READ)?;

    let group_offer = offer_handle(session.handle(), group.handle(), AccessRights::WRITE)?;
    session.write_all(&(group_offer as u64).to_le_bytes())?;

    Ok((Socket::from_handle(reader), session))
}

fn release_job_input(session: Socket) -> Result<(), Error> {
    session.write_all(&[0])?;
    let mut ack = [0u8; 1];
    session.read_exact(&mut ack)?;
    Ok(())
}

struct Stage {
    name: String,
    args: Vec<String>,
    grants: Vec<Grant>,
}

type Pending = (String, SuspendedProcess);
type Child = (String, Process);

pub fn launch_command(name: &str, args: &[String], grants: Vec<Grant>, context: &ShellContext) -> ShellResult {
    run(vec![Stage { name: name.into(), args: args.to_vec(), grants }], context)
}

pub fn launch_base(base: BaseNode, context: &ShellContext) -> ShellResult {
    let mut stages = Vec::new();
    if let Err(e) = collect_stages(base, &mut stages) {
        return ShellResult::FailedToLaunch("pipeline".into(), e);
    }
    run(stages, context)
}

fn collect_stages(node: BaseNode, stages: &mut Vec<Stage>) -> Result<(), Error> {
    match node {
        BaseNode::Cmd(CommandNode::Run { exec, args, grants }) => {
            stages.push(Stage { name: exec, args, grants });
            Ok(())
        },
        BaseNode::Pipe(left, right) => {
            collect_stages(*left, stages)?;
            collect_stages(*right, stages)
        },
        BaseNode::Cmd(_) => Err(Error::invalid_argument("shell builtins cannot be used as packet pipeline stages".into())),
    }
}

fn run(stages: Vec<Stage>, context: &ShellContext) -> ShellResult {
    let group = match TaskGroup::create() {
        Ok(group) => group,
        Err(e) => return pipeline_launch_error(e),
    };
    let (input, session) = match open_job_input(&group) {
        Ok(pair) => pair,
        Err(e) => return pipeline_launch_error(e),
    };

    let result = run_with_input(stages, context, input, &group);

    if let Err(e) = release_job_input(session) {
        terminal_println!("dusk: cannot return keyboard to prompt: {e}");
    }

    result
}

fn run_with_input(stages: Vec<Stage>, context: &ShellContext, input: Socket, group: &TaskGroup) -> ShellResult {
    let mut reports = Vec::new();
    let result = run_stages(stages, context, input, group, &mut reports);
    for report in reports {
        let _ = report.join();
    }
    result
}

fn run_stages(stages: Vec<Stage>, context: &ShellContext, input: Socket, group: &TaskGroup, reports: &mut Vec<JoinHandle<()>>) -> ShellResult {
    let (pending, final_input) = match spawn_stages(stages, context, input, group, reports) {
        Ok(pair) => pair,
        Err(result) => return result,
    };

    if let Err(e) = context.foreground.begin() {
        return ShellResult::FailedToLaunch("pipeline".into(), e);
    }

    let result = run_foreground(pending, final_input, group);
    if let Err(e) = context.foreground.finish() {
        terminal_println!("dusk: cannot restore terminal: {e}");
    }
    result
}

fn spawn_stages(
    stages: Vec<Stage>,
    context: &ShellContext,
    mut input: Socket,
    group: &TaskGroup,
    reports: &mut Vec<JoinHandle<()>>,
) -> Result<(Vec<Pending>, Socket), ShellResult> {
    let mut launcher = Launcher::connect().map_err(pipeline_launch_error)?;
    let mut registry = VRegistryClient::connect().map_err(pipeline_launch_error)?;
    let mut pending = Vec::with_capacity(stages.len());

    let capabilities: Vec<_> = env::capabilities()
        .iter()
        .copied()
        .filter(|grant| matches!(grant.capability, CAP_APP_TERM_REQUEST | CAP_APP_TERM_REPLY) || is_attachment(grant.capability))
        .collect();

    for Stage { name, args, grants } in stages {
        let (next_input, child_output) = Socket::new_packet_pipe().map_err(|e| launch_error(&name, e))?;
        let (report_input, child_report) = Socket::new_packet_pipe().map_err(|e| launch_error(&name, e))?;

        let file;
        let exec = if name.contains('/') {
            file = open_executable(&name, context)?;
            Exec::file(&file, file_name(&name))
        } else {
            let app = registry.resolve(&name).map_err(|e| stage_error(&name, e))?;
            Exec::new(app.into_target()).invocation_name(name.clone())
        };

        let designated = designations(&name, &args, &grants, context)?;
        let exec = exec
            .args(args)
            .source(&input)
            .sink(&child_output)
            .report(&child_report)
            .cwd(context.cwd_place())
            .designations(designated)
            .inherit_offers(capabilities.iter().copied())
            .task_group(group);

        let process = launcher.spawn_suspended(exec).map_err(|e| stage_error(&name, e))?;
        reports.push(watch_reports(file_name(&name).into(), report_input).map_err(|e| launch_error(&name, e))?);
        pending.push((name, process));
        input = next_input;
    }

    Ok((pending, input))
}

fn stage_error(name: &str, e: Error) -> ShellResult {
    if e.kind == ErrorKind::NotFound { ShellResult::NotFound(name.into()) } else { launch_error(name, e) }
}

fn open_executable(path: &str, context: &ShellContext) -> Result<File, ShellResult> {
    if file_name(path).is_empty() {
        return Err(ShellResult::NotFound(path.into()));
    }
    resolve_from(&Path::new(path), env::root(), context.cwd_handle(), AccessRights::READ | AccessRights::EXECUTE)
        .map(File::from_handle)
        .map_err(|e| stage_error(path, e))
}

fn file_name(path: &str) -> &str { path.rsplit('/').next().unwrap_or(path) }

fn watch_reports(name: String, source: Socket) -> Result<JoinHandle<()>, Error> {
    thread::Builder::new().spawn(move || {
        if let Err(e) = render_report(&name, source, &TerminalWriter) {
            terminal_println!("dusk: cannot show messages from {name}: {e}");
        }
    })
    .map_err(Error::from)
}

fn run_foreground(pending: Vec<Pending>, final_input: Socket, group: &TaskGroup) -> ShellResult {
    let mut children = Vec::with_capacity(pending.len());
    for (name, stage) in pending {
        match stage.resume() {
            Ok(process) => children.push((name, process)),
            Err(e) => {
                drop(final_input);
                stop_children(&children, group);
                return launch_error(&name, e);
            },
        }
    }

    let producer = children.last().map(|(name, _)| name.as_str()).unwrap_or("pipeline");

    // drain while the processes run. waiting first can deadlock
    if let Err(e) = render(final_input, &TerminalWriter) {
        stop_children(&children, group);
        return ShellResult::from_render_error(producer, e);
    }

    let mut result = ShellResult::None;
    for (name, process) in &children {
        match process.wait() {
            Ok(info) => result = ShellResult::Launched(info),
            Err(e) => {
                stop_children(&children, group);
                return ShellResult::FailedToWait(name.clone(), e);
            },
        }
    }
    result
}

fn stop_children(children: &[Child], group: &TaskGroup) {
    if group.kill().is_err() {
        for (_, process) in children {
            let _ = process.send_kill();
        }
    }
    for (_, process) in children {
        let _ = process.wait();
    }
}

fn designations(name: &str, args: &[String], grants: &[Grant], context: &ShellContext) -> Result<Vec<Designated>, ShellResult> {
    let mut designated = Vec::with_capacity(grants.len());
    for Grant { access, path } in grants {
        let item = grant(path, *access, env::root(), context.cwd_handle())
            .map_err(|e| launch_error(name, e.context(format_args!("cannot grant '{path}'"))))?;
        designated.push(item);
    }
    if designated.len() > MAX_DESIGNATED {
        return Err(launch_error(name, Error::invalid_argument("too many grants".into())));
    }
    let mut found: Vec<_> = designate(args, env::root(), context.cwd_handle())
        .into_iter()
        .filter(|found| !designated.iter().any(|granted| granted.path == found.path))
        .collect();
    found.truncate(MAX_DESIGNATED - designated.len());
    designated.extend(found);
    Ok(designated)
}
