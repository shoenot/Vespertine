mod client;
mod pci;

use std::process::ExitCode;

use vcli::args::{
    Command,
    Opt,
};
use vespertine_abi::packet::{
    KIND_ERROR,
    TYPE_FIRST_RECORD,
};
use vstd::packet::record::{
    ENUM,
    Field,
    NUMBER,
    TEXT,
};
use vstd::packet::{
    PacketOutput,
    PacketRef,
    RecordDescriptor,
};
use vstd::{
    Error,
    StdResult,
};
use vsystem::device::{
    DEVICE_OPERATION,
    DeviceOperation,
    DeviceSummary,
    Operation,
};
use vsystem::service::Outcome;

use crate::client::DeviceManager;
use crate::pci::PciIds;

const HELP: &str = "\
Manage devices and their drivers.

Usage: dvc <command> [options] [device]

  list [--all]                 List devices
  load [--no-wait] <device>    Start a device's driver
  unload [--no-wait] <device>  Stop a device's driver until it is loaded again

A device is named by its path (/Devices/<category>/<name> or <category>/<name>) or its address (00:02.0).

Options:
  -a, --all      Include bridges
      --no-wait  Return once the request is accepted
  -h, --help     Show this help";

const ALL: &[Opt] = &[Opt::flag("all", Some('a'), Some("all"))];
const NO_WAIT: &[Opt] = &[Opt::flag("no-wait", None, Some("no-wait"))];
const DEVICES: &str = "/Devices/";
const PCI_BRIDGE: u32 = 0x06;

const DEVICE: RecordDescriptor = RecordDescriptor {
    id: TYPE_FIRST_RECORD,
    name: "vespertine.dvc.Device",
    version: 1,
    fields: &[
        ("bus", TEXT),
        ("address", TEXT),
        ("vendor_id", NUMBER),
        ("vendor", TEXT),
        ("device_id", NUMBER),
        ("name", TEXT),
        ("class", NUMBER),
        ("type", TEXT),
        ("driver", TEXT),
        ("pid", TEXT),
        ("state", ENUM),
        ("path", TEXT),
        ("detail", TEXT),
    ],
};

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
        "load" => operate(out, Operation::Load, args),
        "unload" => operate(out, Operation::Unload, args),
        "help" | "--help" | "-h" => out.emit_text(HELP).map(|_| true),
        _ => Err(Error::invalid_argument(format!("unknown command {command:?}, try 'dvc help'"))),
    }
}

fn list(out: &mut PacketOutput, args: &[String]) -> StdResult<bool> {
    let matches = Command::new("list").options(ALL).parse(args)?;
    if matches.positional_count() != 0 {
        return Err(Error::invalid_argument("usage: dvc list [--all]".into()));
    }

    let all = matches.flag("all");
    let ids = PciIds::load()?;
    let devices = DeviceManager::connect()?.list()?;
    let mut rows = out.records(DEVICE)?;
    for device in devices.iter().filter(|device| all || !is_bridge(device)) {
        let (vendor, name) = ids.names(device.vendor, device.product);
        let path = if device.entry.is_empty() { String::new() } else { format!("{DEVICES}{}", device.entry) };
        let fields = [
            Field::Text(&device.bus),
            Field::Text(&device.address),
            Field::Number(device.vendor.into()),
            Field::Text(vendor.unwrap_or_default()),
            Field::Number(device.product.into()),
            Field::Text(name.unwrap_or_default()),
            Field::Number(device.class.into()),
            Field::Text(&device.kind),
            Field::Text(&device.driver),
            Field::Text(&device.pid),
            device.state.field(),
            Field::Text(&path),
            Field::Text(&device.detail),
        ];
        rows.row(&fields, || {
            let vendor = vendor.map_or_else(|| format!("Unknown [{:04x}]", device.vendor), String::from);
            let kind = device.kind.split(" (").next().unwrap_or(&device.kind);
            let name = name.map_or_else(|| format!("{kind} [{:04x}]", device.product), String::from);
            Some(format!("{vendor:<24.24}  {name:<44.44}  {:<10}  {path}", device.state.as_str()))
        })?;
    }
    Ok(true)
}

fn operate(out: &mut PacketOutput, operation: Operation, args: &[String]) -> StdResult<bool> {
    let matches = Command::new(operation.as_str()).options(NO_WAIT).parse(args)?;
    let [name] = matches.positionals() else {
        return Err(Error::invalid_argument(format!("usage: dvc {} [--no-wait] <device>", operation.as_str())));
    };

    let mut manager = DeviceManager::connect()?;
    let node = resolve(&manager.list()?, name)?.node;
    let result = manager.operate(node, operation, !matches.flag("no-wait"))?;
    out.records(DEVICE_OPERATION)?.row(&result.fields(), || Some(describe(&result)))?;
    Ok(!matches!(result.outcome, Outcome::Failed | Outcome::Superseded))
}

fn resolve<'a>(devices: &'a [DeviceSummary], name: &str) -> StdResult<&'a DeviceSummary> {
    let entry = name.strip_prefix(DEVICES).unwrap_or(name);
    devices
        .iter()
        .find(|device| device.address == name || !entry.is_empty() && device.entry == entry)
        .ok_or_else(|| Error::not_found(format!("no device '{name}', try 'dvc list --all'")))
}

fn is_bridge(device: &DeviceSummary) -> bool { device.bus == "pci" && device.class >> 16 == PCI_BRIDGE }

fn describe(result: &DeviceOperation) -> String {
    let DeviceOperation { address, entry, operation, outcome, current, detail } = result;
    let (operation, current) = (operation.as_str(), current.as_str());
    let name = format!("{DEVICES}{entry} ({address})");
    match outcome {
        Outcome::Completed => format!("{name}: {operation} completed, now {current}"),
        Outcome::Unchanged => format!("{name} is already {current}"),
        Outcome::Accepted => format!("{name}: {operation} accepted"),
        Outcome::Superseded => format!("{name}: {operation} was {detail}"),
        Outcome::Failed => format!("{name}: {operation} failed, now {current}: {detail}"),
    }
}
