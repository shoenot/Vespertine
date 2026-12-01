use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;

use vrt::println;
use vstd::hesper::Launcher;
use vstd::socket::Socket;
use vstd::{
    Error,
    ErrorKind,
    HandleWriter,
    Process,
    env,
};

use crate::error::{
    launch_error,
    pipeline_launch_error,
};
use crate::parser::ast::{
    BaseNode,
    CommandNode,
};
use crate::render::render;
use crate::runtime::env::ShellContext;
use crate::sys::ShellResult;

struct Stage {
    name: String,
    args: Vec<String>,
}

type Child = (String, Arc<Process>);

pub fn launch_command(name: &str, args: &[String], context: &ShellContext) -> ShellResult {
    run(vec![Stage { name: name.into(), args: args.to_vec() }], context)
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
        BaseNode::Cmd(CommandNode::Run { exec, args }) => {
            stages.push(Stage { name: exec, args });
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
    let mut children = Vec::new();
    let final_input = match spawn_stages(stages, context, &mut children) {
        Ok(socket) => socket,
        Err(result) => {
            stop_children(&children);
            return result;
        },
    };

    let targets = children.iter().map(|(_, process)| Arc::clone(process)).collect();

    if let Err(e) = context.foreground.begin(targets) {
        drop(final_input);
        stop_children(&children);
        return ShellResult::FailedToLaunch("pipeline".into(), e);
    }

    let result = run_foreground(children, final_input);
    if let Err(e) = context.foreground.finish() {
        println!("dusk: cannot restore terminal: {e}");
    }
    result
}

fn spawn_stages(stages: Vec<Stage>, context: &ShellContext, children: &mut Vec<Child>) -> Result<Socket, ShellResult> {
    let mut launcher = Launcher::connect().map_err(pipeline_launch_error)?;

    // a command starts with an empty packet stream
    // so commands that expect piped input see EOF immediately
    let (mut input, _empty_writer) = Socket::new_pair().map_err(pipeline_launch_error)?;

    for Stage { name, args } in stages {
        let (next_input, child_output) = Socket::new_pair().map_err(|e| launch_error(&name, e))?;

        let process = launcher
            .launch(&name, &args, input.handle(), child_output.handle(), context.cwd_handle())
            .map_err(|e| if e.kind == ErrorKind::NotFound { ShellResult::NotFound(name.clone()) } else { launch_error(&name, e) })?;

        children.push((name, Arc::new(process)));

        drop(child_output);
        input = next_input;
    }

    Ok(input)
}

fn run_foreground(children: Vec<Child>, final_input: Socket) -> ShellResult {
    for (name, process) in &children {
        if let Err(e) = process.resume() {
            drop(final_input);
            stop_children(&children);
            return launch_error(&name, e);
        }
    }

    let producer = children.last().map(|(name, _)| name.as_str()).unwrap_or("pipeline");

    // drain while the processes run. waiting first can deadlock
    if let Err(e) = render(final_input, &HandleWriter::new(env::sink())) {
        stop_children(&children);
        return ShellResult::from_render_error(producer, e);
    }

    let mut result = ShellResult::None;
    for (name, process) in &children {
        match process.wait() {
            Ok(info) => result = ShellResult::Launched(info),
            Err(e) => {
                stop_children(&children);
                return ShellResult::FailedToWait(name.clone(), e);
            },
        }
    }
    result
}

fn stop_children(children: &[Child]) {
    for (_, process) in children {
        let _ = process.send_kill();
    }
    for (_, process) in children {
        let _ = process.wait();
    }
}
