use vespertine_abi::packet::{KIND_BYTES, KIND_VALUE};
use vstd::launcher::{Program, Stdio};
use vstd::typed::{DATETIME_HAS_OFFSET, DateTimeValue};
use vstd::packet::{
    Packet, PacketOutput, PacketReader, Presentation, ServicePacketReader, decode_datetime_value, decode_u64_value, encode_datetime_value, encode_u64_value,
};
use vstd::socket::Socket;
use vstd::{Error, ErrorKind, Read, Write, env};
use vespertine_abi::packet::{KIND_TYPE_DESCRIPTION, TYPE_FIRST_RECORD};
use vstd::packet::{PacketRef, PendingPacketWrite, PipelineReadError, PipelineReader, RecordDescriptor};

fn sample_date() -> DateTimeValue {
    DateTimeValue {
        unix_seconds: 1_796_083_200, // 2026-12-01 00:00:00 UTC
        nanos: 123_456_789,
        offset_minutes: 0,
        flags: DATETIME_HAS_OFFSET,
        calendar: 0,
        reserved: 0,
    }
}

fn next_packet(
    reader: &mut ServicePacketReader,
    source: &Socket,
) -> Result<Packet, Error> {
    reader.read_packet(source)?
        .ok_or_else(|| Error::end_of_stream("missing chunk probe packet".into()))
}

pub fn posix_packet_adapter_test() -> Result<(), Error> {
    use vespertine_abi::{Invocation, ProcTermReason, Signal, WaitItem, WaitOp};
    use vstd::launcher::{Launcher, Place};
    use vstd::packet::record::encode_description;

    let mut launcher = Launcher::connect()?;
    let mut run = |mode: &str, source: &Socket, sink: &Socket| -> Result<(), Error> {
        let child = launcher.launch_with_capabilities(
            Program::App("ctest"), &[mode.into()],
            Stdio { source: source.handle(), sink: sink.handle(), report: env::report() },
            Place::root(), Place::cwd(), &[], &[],
        )?;
        let result = (|| {
            child.resume()?;
            let mut item = WaitItem {
                handle: child.handle(), signal: Signal::TERMINATED, pending: Signal(0),
            };
            let op = Invocation::Wait(WaitOp::ManyTimed {
                items_ptr: core::ptr::addr_of_mut!(item) as usize,
                count: 1,
                timeout_ns: 5_000_000_000,
            });
            if vsys::sys_invoke(env::self_handle(), &op)? == 0 {
                return Err(Error::unknown(alloc::format!("ctest {mode} timed out")));
            }
            let info = child.info()?;
            if info.term_reason != ProcTermReason::Exited || info.term_code != 0 {
                return Err(Error::application(alloc::format!("ctest {mode} failed: {info:?}")));
            }
            Ok(())
        })();
        if result.is_err() {
            let _ = child.send_kill();
        }
        result
    };

    // Keep the writer open. EOF must not make a readiness check appear to pass.
    for length in [4096, 32 * 1024] {
        let bytes = alloc::vec![b'a'; length];
        for mode in ["packet-first-read", "packet-first-poll"] {
            let (source, input) = Socket::new_packet_pipe()?;
            let (_output, sink) = Socket::new_packet_pipe()?;
            input.publish_packet(PacketRef::new(KIND_BYTES, &bytes), false)?;
            run(mode, &source, &sink)?;
        }
    }

    let (empty, empty_sink) = Socket::new_packet_pipe()?;
    drop(empty_sink);
    let (output, sink) = Socket::new_packet_pipe()?;
    let mut filled = 0;
    let bytes = [b'a'; 4096];
    loop {
        match sink.publish_packet(PacketRef::new(KIND_BYTES, &bytes), true) {
            Ok(()) => filled += 1,
            Err(error) if error.kind == vstd::ErrorKind::WouldBlock => break,
            Err(error) => return Err(error),
        }
    }
    assert!(filled > 0);
    run("packet-output-full", &empty, &sink)?;

    let mut reader = ServicePacketReader::service();
    assert_eq!(next_packet(&mut reader, &output)?.payload, bytes);
    run("packet-output-ready", &empty, &sink)?;
    for _ in 1..filled {
        let packet = next_packet(&mut reader, &output)?;
        assert_eq!(packet.kind, KIND_BYTES);
        assert_eq!(packet.payload, bytes);
    }
    let packet = next_packet(&mut reader, &output)?;
    assert_eq!(packet.kind, KIND_BYTES);
    assert_eq!(packet.payload, [b'b'; 4096]);
    let error = output.try_reader().read(&mut [0]).expect_err("extra bytes after atomic writes");
    assert_eq!(error.kind, vstd::ErrorKind::WouldBlock);
    drop(output);
    run("packet-output-closed", &empty, &sink)?;

    let schema = encode_description(TYPE_FIRST_RECORD, "vtest.Forwarded", 1, &[])?;
    let date = encode_datetime_value(sample_date());
    let (source, input) = Socket::new_packet_pipe()?;
    let (output, sink) = Socket::new_packet_pipe()?;
    input.publish_packet(PacketRef::new(KIND_TYPE_DESCRIPTION, &schema), false)?;
    input.publish_packet(PacketRef { kind: KIND_VALUE, payload: &date, display: Some("Tuesday") }, false)?;
    input.publish_packet(PacketRef::new(KIND_BYTES, b"xyz"), false)?;
    drop(input);
    run("packet-mixed", &source, &sink)?;
    drop(sink);

    let mut reader = ServicePacketReader::service();
    let declaration = next_packet(&mut reader, &output)?;
    assert_eq!(declaration.kind, KIND_TYPE_DESCRIPTION);
    assert_eq!(declaration.payload, schema);
    let value = next_packet(&mut reader, &output)?;
    assert_eq!(value.kind, KIND_VALUE);
    assert_eq!(value.payload, date);
    assert_eq!(value.display.as_deref(), Some("Tuesday"));
    assert!(reader.read_packet(&output)?.is_none());
    Ok(())
}
