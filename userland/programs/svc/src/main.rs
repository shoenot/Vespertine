use std::process::ExitCode;

use vcli::args::{Command, Opt};
use vespertine_abi::packet::KIND_ERROR;
use vstd::{Error, StdResult, packet::{PacketOutput, PacketRef}, typed::datetime_display};
use vsystem::service::{Enablement, EnablementRequest, OperateRequest, Operation, Outcome, SERVICE_OPERATION, SERVICE_SUMMARY, ServiceOperation, ServiceSummary};

use crate::client::ServiceManager;


mod client;

const HELP: &str = "\
Manage system services.

Usage: svc <command> [options] [service]

  list                           List every service
  status <service>               Show one service
  start [--no-wait] <service>    Start a service
  stop [--no-wait] <service>     Stop a service
  restart [--no-wait] <service>  Stop a service if it is running, then start it
  enable [--now] <service>       Start a service at boot
  disable [--now] <service>      Don't start a service at boot

Options:
      --no-wait  Return once the request is accepted
  -n, --now      Also start or stop the service now
  -h, --help     Show this help";

const NOW: &[Opt] = &[Opt::flag("now", Some('n'), Some("now"))];
const NO_WAIT: &[Opt] = &[Opt::flag("no-wait", None, Some("no-wait"))];

fn main() -> ExitCode {
    let mut out = PacketOutput::stdout();

    match run(&mut out) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(error) => {
            let message = error.to_string();
            let _ = out.send(PacketRef::new(KIND_ERROR, message.as_bytes()));
            ExitCode::FAILURE
        },
    }
}

fn run(out: &mut PacketOutput) -> StdResult<bool> {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let Some((command, args)) = argv.split_first() else {
        return Err(Error::invalid_argument(HELP.into()));
    };

    match command.as_str() {
        "list" => list(out, args),
        "status" => status(out, args),
        "start" => operate(out, Operation::Start, args),
        "stop" => operate(out, Operation::Stop, args),
        "restart" => operate(out, Operation::Restart, args),
        "enable" => set_enablement(out, Enablement::Enabled, args),
        "disable" => set_enablement(out, Enablement::Disabled, args),
        "help" | "--help" | "-h" => out.emit_text(HELP).map(|_| true),
        _ => Err(Error::invalid_argument(format!("unknown command {command:?}, try 'svc help'"))),
    }
}

fn list(out: &mut PacketOutput, args: &[String]) -> StdResult<bool> {
    if !args.is_empty() { return Err(Error::invalid_argument("usage: svc list".into())) };
    show(out, &ServiceManager::connect()?.list()?)
}

fn status(out: &mut PacketOutput, args: &[String]) -> StdResult<bool> {
    let [name] = args else { return Err(Error::invalid_argument("usage: svc status <service>".into())) };
    show(out, &[ServiceManager::connect()?.status(name)?])
}

fn show(out: &mut PacketOutput, services: &[ServiceSummary]) -> StdResult<bool> {
    let mut rows = out.records(SERVICE_SUMMARY)?;
    for service in services {
        rows.row(&service.fields(), || {
            let ServiceSummary { name, pid, state, since, enablement } = service;
            Some(format!("{name:<12} {:<9} {:<9} {pid:>6}  since {}", enablement.as_str(), state.as_str(), datetime_display(*since)))
        })?;
    }
    Ok(true)
}

fn operate(out: &mut PacketOutput, operation: Operation, args: &[String]) -> StdResult<bool> {
    let matches = Command::new(operation.as_str()).options(NO_WAIT).parse(args)?;
    let [name] = matches.positionals() else {
        return Err(Error::invalid_argument(format!("usage: svc {} [--no-wait] <service>", operation.as_str())));
    };

    let request = OperateRequest { name: (*name).into(), operation, wait: !matches.flag("no-wait") };
    report(out, &ServiceManager::connect()?.operate(&request)?)
}

fn set_enablement(out: &mut PacketOutput, enablement: Enablement, args: &[String]) -> StdResult<bool> {
    let (command, operation) = match enablement {
        Enablement::Enabled => ("enable", Operation::Start),
        Enablement::Disabled => ("disable", Operation::Stop),
    };
    let matches = Command::new(command).options(NOW).parse(args)?;
    let [name] = matches.positionals() else {
        return Err(Error::invalid_argument(format!("usage: svc {command} [--now] <service>")));
    };

    let mut manager = ServiceManager::connect()?;
    let summary = manager.set_enablement(&EnablementRequest { name: (*name).into(), enablement })?;
    out.records(SERVICE_SUMMARY)?.row(&summary.fields(), || {
        Some(format!("{}: {}, currently {}", summary.name, summary.enablement.as_str(), summary.state.as_str()))
    })?;
    if !matches.flag("now") {
        return Ok(true);
    }
    report(out, &manager.operate(&OperateRequest { name: (*name).into(), operation, wait: true })?)
}

fn report(out: &mut PacketOutput, result: &ServiceOperation) -> StdResult<bool> {
    out.records(SERVICE_OPERATION)?.row(&result.fields(), || Some(describe(result)))?;
    Ok(!matches!(result.outcome, Outcome::Failed | Outcome::Superseded))
}

fn describe(result: &ServiceOperation) -> String {
    let ServiceOperation { name, operation, outcome, current, detail, .. } = result;
    let (operation, current) = (operation.as_str(), current.as_str());
    match outcome {
        Outcome::Completed => format!("{name}: {operation} completed, now {current}"),
        Outcome::Unchanged => format!("{name} is already {current}"),
        Outcome::Accepted => format!("{name}: {operation} accepted"),
        Outcome::Superseded => format!("{name}: {operation} was {detail}"),
        Outcome::Failed => format!("{name}: {operation} failed, now {current}: {detail}"),
    }
}
