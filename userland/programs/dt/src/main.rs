#![no_std]
#![no_main]

extern crate alloc;

use chrono::{
    DateTime,
    Offset,
    TimeZone,
    Utc,
};
use chrono_tz::Tz;
use vcli::args::{
    Command,
    Opt,
};
use vespertine_abi::packet::{
    KIND_ERROR,
    KIND_VALUE,
    MAX_FRAME_BODY,
};
use vespertine_abi::typed::{
    DATETIME_HAS_OFFSET,
    DateTimeValue,
};
use vstd::clock::Time;
use vstd::packet::{
    PacketOutput,
    PacketReader,
    PacketRef,
    Presentation,
    decode_datetime_value,
    encode_datetime_value,
};
use vstd::prelude::*;
use vstd::typed::{
    DateTimeStyle,
    datetime_display,
};

static OPTIONS: &[Opt] = &[Opt::value("display", Some('d'), Some("display")), Opt::value("timezone", Some('z'), Some("timezone"))];

const INPUT_LIMIT: usize = 1024 * 1024;

#[vapp::main]
fn main() {
    let sink = Socket::borrow_handle(env::sink());
    let mut out = PacketOutput::new(sink, Presentation::Preserve);

    if let Err(error) = run(&mut out) {
        let message = error.to_string();
        let _ = out.send(PacketRef::new(KIND_ERROR, message.as_bytes()));
        let _ = vsys::sys_close(env::sink());
        vsys::sys_terminate(1);
    }
}

fn run(out: &mut PacketOutput<Socket>) -> Result<(), Error> {
    let argv = env::args();
    let args = argv.get(1..).unwrap_or_default();

    let (command, options) = match args.split_first() {
        None => ("now", &[][..]),
        Some((name, rest)) if name == "now" => ("now", rest),
        Some((name, rest)) if name == "from" => ("from", rest),
        _ => return Err(Error::invalid_argument("usage: dt [now|from] [--display STYLE] [--timezone ZONE]".into())),
    };

    let matches = Command::new(command).options(OPTIONS).allow_positionals(command == "from").parse(options).map_err(Error::from)?;

    let style = parse_display(matches.value("display"))?;
    let zone = matches
        .value("timezone")
        .map(|name| name.parse::<Tz>())
        .transpose()
        .map_err(|_| Error::invalid_argument("invalid timezone".into()))?;

    if command == "now" {
        let (seconds, nanos) = Time::now();
        let seconds = i64::try_from(seconds).map_err(|_| Error::invalid_argument("clock timestamp out of range".into()))?;
        let nanos = u32::try_from(nanos).map_err(|_| Error::invalid_argument("clock nanoseconds out of range".into()))?;

        return emit(out, utc_value(seconds, nanos)?, zone, style);
    }

    match matches.positionals() {
        [] => map_input(out, zone, style),
        [text] => emit(out, parse_timestamp(text)?, zone, style),
        _ => Err(Error::invalid_argument("dt from accepts one timestamp".into())),
    }
}

fn map_input(out: &mut PacketOutput<Socket>, zone: Option<Tz>, style: Option<DateTimeStyle>) -> Result<(), Error> {
    let source = Socket::borrow_handle(env::source());
    let mut reader = PacketReader::<{ MAX_FRAME_BODY as usize }>::new(INPUT_LIMIT);

    while let Some(packet) = reader.read_packet(&source)? {
        match packet.kind {
            KIND_VALUE => {
                let value = decode_datetime_value(&packet.payload)?;
                emit(out, value, zone, style)?;
            },
            KIND_ERROR => {
                let message =
                    core::str::from_utf8(&packet.payload).map_err(|_| Error::invalid_encoding("invalid upstream error".into()))?;
                return Err(Error::application(message.into()));
            },
            kind => {
                return Err(Error::invalid_argument(format!("dt from expected a datetime value, received packet kind {kind}")));
            },
        }
    }

    Ok(())
}

fn emit(out: &mut PacketOutput<Socket>, mut value: DateTimeValue, zone: Option<Tz>, style: Option<DateTimeStyle>) -> Result<(), Error> {
    let instant = DateTime::<Utc>::from_timestamp(value.unix_seconds, value.nanos)
        .ok_or_else(|| Error::invalid_argument("timestamp out of range".into()))?;

    if let Some(zone) = zone {
        let offset = zone.offset_from_utc_datetime(&instant.naive_utc());
        value.offset_minutes = offset.fix().local_minus_utc() / 60;
        value.flags |= DATETIME_HAS_OFFSET;
    }

    if !(-1439..=1439).contains(&value.offset_minutes) {
        return Err(Error::invalid_argument("invalid UTC offset".into()));
    }

    let payload = encode_datetime_value(value);
    out.emit_value(&payload, || style.map(|style| datetime_display(value).style(style).to_string()))
}

fn utc_value(seconds: i64, nanos: u32) -> Result<DateTimeValue, Error> {
    if nanos >= 1_000_000_000 {
        return Err(Error::invalid_argument("invalid timestamp nanoseconds".into()));
    }

    Ok(DateTimeValue { unix_seconds: seconds, nanos, offset_minutes: 0, flags: DATETIME_HAS_OFFSET, calendar: 0, reserved: 0 })
}

fn parse_timestamp(text: &str) -> Result<DateTimeValue, Error> {
    if let Ok(seconds) = text.parse::<i64>() {
        return utc_value(seconds, 0);
    }

    let datetime =
        DateTime::parse_from_rfc3339(text).map_err(|_| Error::invalid_argument("expected Unix seconds or an RFC 3339 timestamp".into()))?;

    let mut value = utc_value(datetime.timestamp(), datetime.timestamp_subsec_nanos())?;
    value.offset_minutes = datetime.offset().local_minus_utc() / 60;
    Ok(value)
}

fn parse_display(raw: Option<&str>) -> Result<Option<DateTimeStyle>, Error> {
    match raw {
        None => Ok(None),
        Some("iso") => Ok(Some(DateTimeStyle::Iso)),
        Some("unix") => Ok(Some(DateTimeStyle::Unix)),
        Some("date") => Ok(Some(DateTimeStyle::Date)),
        Some("time") => Ok(Some(DateTimeStyle::Time)),
        Some(_) => Err(Error::invalid_argument("display must be iso, unix, date, or time".into())),
    }
}
