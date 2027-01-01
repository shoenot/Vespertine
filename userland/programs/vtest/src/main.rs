#![feature(vespertine_ext, dirfd, rename_noreplace, tcp_keepalive)]
mod tests;

use vespertine_abi::packet::KIND_ERROR;
use vstd::packet::{
    PacketOutput,
    PacketRef,
};
use vstd::{
    Error,
};

fn main() {
    let mut out = PacketOutput::stdout();

    if let Err(error) = run(&mut out) {
        let message = format!("{error}");
        let _ = out.send(PacketRef::new(KIND_ERROR, message.as_bytes()));
        std::process::exit(1);
    }
}

pub const HELP: &'static str = "available tests: all, process, asyncio, threads, port, posix-packet-adapter, interrupt, keyboard, threads-probe, network, network-std, network-denied, network-lost, network-echo, network-stall, network-cancel, network-reuse, network-drain, network-reset";

fn run(out: &mut PacketOutput) -> Result<(), Error> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let command = args.first().map(|arg| arg.as_str()).unwrap_or("all");

    match command {
        "help" | "--help" | "-h" => return out.emit_text(HELP),

        "all" => tests::run_all()?,
        "async" => tests::run_async_test()?,
        "threads" => tests::thread_tests()?,
        "port" => tests::port_tests()?,
        "event" => tests::event_test()?,
        "files" => tests::files_test()?,
        "disk" => return out.emit_text(&tests::disk_bench()?),
        "process" => tests::process_test()?,
        "process-child" => return tests::process_child(),
        "process-cat" => return tests::process_cat(),
        "process-where" => return tests::process_where(),
        "ring" => tests::ring_test()?,
        "network" => tests::network_test()?,
        "network-denied" => tests::network_denied_test()?,
        "network-denied-child" => return tests::network_denied_child(),
        "network-lost" => tests::network_lost_test()?,
        "network-std" => tests::network_std_test()?,
        "network-echo" => tests::network_echo_test()?,
        "network-cancel" => tests::network_cancel_test()?,
        "network-reuse" => tests::network_reuse_test()?,
        "network-drain" => tests::network_drain_test()?,
        "network-reset" => tests::network_reset_test()?,
        "network-stall" => tests::network_stall_test()?,
        "network-client-test" => tests::network_client_test()?,
        "posix-packet-adapter" => tests::posix_packet_adapter_test()?,

        "interrupt" => return tests::interrupt_probe(),
        "keyboard" => return tests::keyboard_probe(),
        "threads-probe" => return tests::threads_probe(),

        _ => return Err(Error::invalid_argument("vtest needs a test to run".into())),
    }

    out.emit_text(&format!("vtest {command}: passed"))
}
