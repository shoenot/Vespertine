use core::num::NonZeroU32;

use vespertine_abi::packet::{
    HEADER_LEN,
    KIND_VALUE,
};
use vstd::packet::{
    PacketRef,
    Reply,
    ReplyBody,
    Request,
    ServicePacketReader,
    decode_reply,
    decode_request,
    decode_u64_value,
    encode_u64_value,
    write_packet,
    write_reply,
    write_request,
    write_u64_value,
};
use vstd::socket::Socket;
use vstd::{
    Error,
    ErrorKind,
    Write,
};

pub fn packet_test() -> Result<(), Error> {
    let (reader, writer) = Socket::new_pair()?;
    reader.set_nonblocking(true)?;

    write_packet(&writer, PacketRef::new(1, b""))?;
    write_packet(&writer, PacketRef::new(0x1234, b"abc"))?;
    writer.close();

    let empty = ServicePacketReader::service().read_packet(&reader)?.ok_or_else(|| Error::unknown("missing empty frame".into()))?;
    assert_eq!(empty.kind, 1);
    assert!(empty.payload.is_empty());

    let data = ServicePacketReader::service().read_packet(&reader)?.ok_or_else(|| Error::unknown("missing data frame".into()))?;
    assert_eq!(data.kind, 0x1234);
    assert_eq!(data.payload.as_slice(), b"abc");

    assert!(
        ServicePacketReader::service().read_packet(&reader).map_err(|error| error.context("packet test: EOF after two frames"))?.is_none(),
        "expected clean EOF",
    );

    // send just one byte after declaring 3
    let incomplete_frame: [u8; HEADER_LEN + 1] = [
        0x75, 0xca, 0x01, 0xc0, // magic
        0x02, 0x00, // version
        0x34, 0x12, // kind
        0x03, 0x00, 0x00, 0x00, // START | END
        0x13, 0x00, 0x00, 0x00, // prefix plus 3 payload bytes
        b'a',
    ];

    for (length, part) in [(HEADER_LEN - 1, "header"), (HEADER_LEN + 1, "payload")] {
        let (reader, writer) = Socket::new_pair()?;
        reader.set_nonblocking(true)?;
        writer.write_all(&incomplete_frame[..length])?;
        writer.close();

        match ServicePacketReader::service().read_packet(&reader) {
            Err(error) => assert_eq!(error.kind, ErrorKind::EndOfStream, "truncated {part}: {error}",),
            Ok(_) => panic!("expected an error for a truncated {part}"),
        }
    }

    u64_value_test()?;
    request_reply_test()?;
    service_client_test()?;
    vreg_session_test()?;
    reply_stream_test()?;
    Ok(())
}

fn u64_value_test() -> Result<(), Error> {
    let (reader, writer) = Socket::new_pair()?;
    reader.set_nonblocking(true)?;
    let value = 0xfedc_ba98_7654_3210;
    write_u64_value(&writer, value)?;
    writer.close();

    let frame = ServicePacketReader::service().read_packet(&reader)?.ok_or_else(|| Error::unknown("missing u64 value frame".into()))?;
    assert_eq!(frame.kind, KIND_VALUE);
    assert_eq!(frame.payload.as_slice(), &[1, 0, 0, 0, 0x10, 0x32, 0x54, 0x76, 0x98, 0xba, 0xdc, 0xfe],);
    assert_eq!(decode_u64_value(&frame.payload)?, value);
    assert!(decode_u64_value(&frame.payload[..11]).is_err());

    let mut wrong_type = frame.payload;
    wrong_type[0] = 2;
    assert!(decode_u64_value(&wrong_type).is_err());

    Ok(())
}

fn request_reply_test() -> Result<(), Error> {
    let (client, server) = Socket::new_pair()?;
    client.set_nonblocking(true)?;
    server.set_nonblocking(true)?;

    write_request(&client, Request { id: 42, operation: 0x4a04, arguments: b"" })?;

    let frame = ServicePacketReader::service().read_packet(&server)?.ok_or_else(|| Error::unknown("missing request".into()))?;
    assert_eq!(frame.payload.as_slice(), &[42, 0, 0, 0, 0x04, 0x4a, 0, 0]);

    let request = decode_request(frame.as_ref())?;
    assert_eq!(request.id, 42);
    assert_eq!(request.operation, 0x4a04);
    assert!(request.arguments.is_empty());
    assert!(decode_reply(frame.as_ref()).is_err());

    write_reply(&server, Reply { id: request.id, body: ReplyBody::Success(&encode_u64_value(17)) })?;

    let frame = ServicePacketReader::service().read_packet(&client)?.ok_or_else(|| Error::unknown("missing success reply".into()))?;
    let reply = decode_reply(frame.as_ref())?;
    assert_eq!(reply.id, 42);
    match reply.body {
        ReplyBody::Success(bytes) => assert_eq!(decode_u64_value(bytes)?, 17),
        ReplyBody::Failure { .. } => panic!("expected success reply"),
    }

    let error_code = NonZeroU32::new(2).unwrap();
    write_reply(&server, Reply { id: 43, body: ReplyBody::Failure { code: error_code, message: "bad request" } })?;

    let mut frame = ServicePacketReader::service().read_packet(&client)?.ok_or_else(|| Error::unknown("missing failure reply".into()))?;
    let reply = decode_reply(frame.as_ref())?;
    assert_eq!(reply.id, 43);
    match reply.body {
        ReplyBody::Failure { code, message } => {
            assert_eq!(code, error_code);
            assert_eq!(message, "bad request");
        },
        ReplyBody::Success(_) => panic!("expected failure reply"),
    }

    frame.payload[8] = 0xff;
    assert!(decode_reply(frame.as_ref()).is_err(), "accepted invalid UTF-8");
    frame.payload.truncate(7);
    assert!(decode_reply(frame.as_ref()).is_err(), "accepted a short reply prefix");

    Ok(())
}

fn service_client_test() -> Result<(), Error> {
    use vstd::packet::{
        CallError,
        ServiceClient,
    };

    let (client_socket, server) = Socket::new_pair()?;
    client_socket.set_nonblocking(true)?;
    server.set_nonblocking(true)?;

    // queue the expected replies so this test needs no server thread
    let code = NonZeroU32::new(2).unwrap();
    write_reply(&server, Reply { id: 1, body: ReplyBody::Failure { code, message: "rejected" } })?;
    write_reply(&server, Reply { id: 2, body: ReplyBody::Success(&encode_u64_value(17)) })?;

    let mut client = ServiceClient::from_transport(client_socket);
    match client.call(0x4a04, None) {
        Err(CallError::Remote { code: received, message }) if received == code && message == "rejected" => {},
        _ => return Err(Error::unknown("expected remote rejection".into())),
    }

    let result = client.call(0x4a04, None).map_err(|error| Error::unknown(alloc::format!("second call failed: {error:?}")))?;
    if result.as_u64()? != 17 {
        return Err(Error::unknown("incorrect service result".into()));
    }

    for expected_id in [1, 2] {
        let frame =
            ServicePacketReader::service().read_packet(&server)?.ok_or_else(|| Error::end_of_stream("missing client request".into()))?;
        let request = decode_request(frame.as_ref())?;
        if request.id != expected_id || request.operation != 0x4a04 || !request.arguments.is_empty() {
            return Err(Error::unknown("incorrect outgoing service request".into()));
        }
    }

    Ok(())
}

fn vreg_session_test() -> Result<(), Error> {
    use vstd::vreg::VRegistryClient;

    let mut registry = VRegistryClient::connect()?;
    registry.count()?;

    let app = registry.resolve("nyx")?;
    if app.command != "nyx" {
        return Err(Error::invalid_encoding("VReg resolved nyx to an unexpected command".into()));
    }

    let apps = registry.list()?;
    if !apps.iter().any(|entry| entry.app_id == app.app_id) {
        return Err(Error::invalid_encoding("VReg list omitted resolved application".into()));
    }

    match registry.resolve("nonexistent@vtest/registry") {
        Err(error) if error.kind == ErrorKind::NotFound => {},
        _ => return Err(Error::unknown("expected missing application error".into())),
    }

    registry.count()?;
    Ok(())
}

fn reply_stream_test() -> Result<(), Error> {
    use vstd::packet::{
        CallError,
        ServiceClient,
        write_item,
    };

    fn call_error(error: CallError) -> Error { Error::unknown(alloc::format!("reply stream test: {error:?}")) }

    let (client, server) = Socket::new_pair()?;
    client.set_nonblocking(true)?;
    server.set_nonblocking(true)?;

    // First request has two items. Second request has none.
    write_item(&server, 1, &encode_u64_value(17))?;
    write_item(&server, 1, &encode_u64_value(29))?;
    for id in [1, 2] {
        write_reply(&server, Reply { id, body: ReplyBody::Success(&[]) })?;
    }

    let mut session = ServiceClient::from_transport(client);
    {
        let mut stream = session.call_stream(10, None).map_err(call_error)?;
        for expected in [17, 29] {
            let item = stream.next_item().map_err(call_error)?.ok_or_else(|| Error::unknown("stream ended early".into()))?;
            if item.as_u64()? != expected {
                return Err(Error::unknown("unexpected stream item".into()));
            }
        }
        if stream.next_item().map_err(call_error)?.is_some() {
            return Err(Error::unknown("extra stream item".into()));
        }
    }

    let mut empty = session.call_stream(10, None).map_err(call_error)?;
    if empty.next_item().map_err(call_error)?.is_some() {
        return Err(Error::unknown("expected an empty stream".into()));
    }

    Ok(())
}

fn interrupted_stream_test() -> Result<(), Error> {
    use vstd::packet::{
        CallError,
        ServiceClient,
        write_item,
    };

    for scenario in ["drop", "wrong id", "early EOF"] {
        let (client, server) = Socket::new_pair()?;
        let id = if scenario == "wrong id" { 2 } else { 1 };
        let mut session = ServiceClient::from_transport(client);

        {
            let mut stream = session.call_stream(10, None).map_err(|error| Error::unknown(alloc::format!("start stream: {error:?}")))?;

            write_item(&server, id, &encode_u64_value(17))?;
            server.close();

            match scenario {
                "drop" => {},
                "wrong id" => {
                    if !matches!(stream.next_item(), Err(CallError::Protocol(_))) {
                        return Err(Error::unknown("accepted wrong stream ID".into()));
                    }
                },
                _ => {
                    if !matches!(stream.next_item(), Ok(Some(_))) || !matches!(stream.next_item(), Err(CallError::Io(_))) {
                        return Err(Error::unknown("accepted incomplete stream".into()));
                    }
                },
            }
        }

        if !matches!(session.call(10, None), Err(CallError::Closed)) {
            return Err(Error::unknown("reused incomplete stream".into()));
        }
    }

    Ok(())
}
