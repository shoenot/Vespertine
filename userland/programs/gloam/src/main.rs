#![no_std]
#![no_main]

pub mod font;
mod input;
mod term;
use core::task::Poll;

use input::translate_key_event;
use vespertine_abi::app::termios::*;
use vespertine_abi::key::KeyEvent;
use vespertine_abi::packet::{
    KIND_BYTES,
    KIND_REPLY,
    MAX_FRAME_BODY,
};
use vespertine_abi::tag::{
    CAP_APP_TERM_REPLY,
    CAP_APP_TERM_REQUEST,
    CAP_FRAMEBUFFER,
    CAP_TERM_CONNECT,
};
use vespertine_abi::{
    CapabilityGrant, ProcSignal, Signal
};
use vrt::thread as rt_thread;
use vstd::fb::Framebuffer;
use vstd::launcher::{
    Launcher,
    Place,
    Program,
    Stdio,
};
use vstd::log::SystemLog;
use vstd::packet::{
    PacketReader,
    PacketRef,
    Reply,
    ReplyBody,
    decode_request,
    encode_reply,
};
use vstd::portal::{
    accept_handle, create_portal, offer_handle
};
use vstd::prelude::*;
use vstd::proc::Waiter;
use vstd::task_group::TaskGroup;
use vstd::term::control::{
    CLEAR,
    GET_CURSOR,
    GET_TERMIOS,
    GET_WINSIZE,
    SET_TERMIOS,
    control_reader,
    decode_ack,
    decode_termios,
    encode_termios,
};
use vstd::time::Time;
use vsys::{
    sys_read,
    sys_write_bytes,
};

use crate::term::{
    Cell,
    INPUT_BATCH_LIMIT,
    PADDING_X,
    PADDING_Y,
    TerminalGrid,
    TerminalInput,
};

extern crate alloc;

pub const FG_COLOR: u32 = 0xe0ddd8;
pub const BG_COLOR: u32 = 0x11080d;

#[vapp::main]
fn main(_pkg: &ProcessInitPackage) -> Result<(), Error> {
    let log = SystemLog::connect();
    let fb_grant = env::capability(CAP_FRAMEBUFFER).ok_or_else(|| Error::access_denied("Gloam requires a framebuffer grant".into()))?;
    let fb = Framebuffer::from_handle(fb_grant.id)?;
    let info = fb.info();

    let width_cols = info.width - 2 * PADDING_X;
    let height_rows = info.height - 2 * PADDING_Y;
    let width_chars = width_cols / font::glyph_width();
    let height_chars = height_rows / font::glyph_height();

    let (app_stdin, term_stdin) = Socket::new_packet_pipe()?;
    let (term_stdout, app_stdout) = Socket::new_packet_pipe()?;
    let (term_requests, app_requests) = Socket::new_packet_pipe()?;
    let (app_replies, term_replies) = Socket::new_packet_pipe()?;

    let (blink_read, blink_write) = Socket::new_pair()?;
    let (connector, accept) = create_portal(CAP_TERM_CONNECT, AccessRights::READ | AccessRights::WRITE)?;

    let mut grid = TerminalGrid {
        width_chars,
        height_chars,
        cursor_x: 0,
        cursor_y: 0,
        cursor_visible: true,
        cursor_blink_on: true,
        termios: Termios::new(),
        can_buffer: Vec::new(),
        current_fg: FG_COLOR,
        current_bg: BG_COLOR,
        cells: vec![Cell { char: ' ', fg: FG_COLOR, bg: BG_COLOR }; width_chars * height_chars],
        back_buffer: vec![BG_COLOR; fb.size_in_bytes / size_of::<u32>()],
        scroll_region: 0..height_chars,
        present_from: None,
        saved_screen: None,
        fb,
        input: TerminalInput::default(),
    };

    grid.clear_screen();

    let kbd_handle = env::source();

    log.write_string("Launching dusk".into())?;

    let control = [
        CapabilityGrant::direct(app_requests.handle(), AccessRights::WRITE, CAP_APP_TERM_REQUEST),
        CapabilityGrant::direct(app_replies.handle(), AccessRights::READ, CAP_APP_TERM_REPLY),
        CapabilityGrant::direct(connector.handle(), AccessRights::READ, CAP_TERM_CONNECT),
    ];

    let shell = Launcher::connect()?.launch_with_capabilities(
        Program::App("dusk"),
        &[],
        Stdio { source: app_stdin.handle(), sink: app_stdout.handle(), report: app_stdout.handle() },
        Place::root(),
        Place::cwd(),
        &[],
        &control,
    )?;

    if let Err(e) = shell.resume() {
        let _ = shell.send_kill();
        return Err(e);
    }

    drop(app_stdin);
    drop(app_stdout);
    drop(app_requests);
    drop(app_replies);

    // Spawn the cursor blinker thread
    rt_thread::spawn(move || {
        let dummy = [1u8; 1];
        loop {
            if Time::sleep_ms(500).is_err() {
                break;
            }
            if sys_write_bytes(blink_write.handle(), &dummy).is_err() {
                break;
            }
        }
    })
    .map_err(|_| Error { kind: ErrorKind::InvalidArgument, message: "Failed to spawn blink thread".into() })?;

    let from_shell = term_stdout.try_reader();
    let from_app_control = term_requests.try_reader();
    let mut control_packets = control_reader();

    let mut job: Option<JobInput> = None;
    let mut output_reader = PacketReader::<{ MAX_FRAME_BODY as usize }>::new(32 * 1024);
    let mut vte_parser = vte::Parser::new();

    'terminal: loop {
        grid.present();
        grid.draw_cursor(grid.cursor_blink_on);

        let writer = job.as_ref().map(|job| &job.writer).unwrap_or(&term_stdin);

        let mut waiter = Waiter::new()
            .readable(kbd_handle) // 0
            .readable(term_stdout.handle()) // 1
            .readable(blink_read.handle()) // 2
            .readable(term_requests.handle()); // 3

        // while idle, dusk can open a job. while active, dusk can release it
        waiter = match &job {
            Some(job) => waiter.on(job.session.handle(), Signal::READABLE | Signal::PEER_CLOSED),
            None => waiter.readable(accept.handle()),
        };

        if grid.input.has_pending() {
            waiter = waiter.on(writer.handle(), Signal::WRITABLE | Signal::PEER_CLOSED);
        }

        waiter.wait()?;
        grid.draw_cursor(false);

        // blink cursor
        if waiter.ready(2) {
            let mut dummy = [0u8; 1];
            let _ = sys_read(blink_read.handle(), dummy.as_mut_ptr(), 1, 0);
            grid.cursor_blink_on = !grid.cursor_blink_on;
        }

        // kbd input - fwd to app, also echo locally
        if waiter.ready(0) {
            grid.cursor_blink_on = true; // make it solid while typing

            const KEY_EVENT_MEM_SIZE: usize = size_of::<KeyEvent>();
            let mut kbd_events = [KeyEvent::zeroed(); 16];
            let kbd_buf_ptr = kbd_events.as_mut_ptr() as *mut u8;
            let kbd_buf_len = kbd_events.len() * size_of::<KeyEvent>();

            match sys_read(kbd_handle, kbd_buf_ptr, kbd_buf_len, 0) {
                Ok(n) if n >= KEY_EVENT_MEM_SIZE => {
                    let event_count = n / KEY_EVENT_MEM_SIZE;
                    let mut translated = Vec::new();

                    for event in &kbd_events[..event_count] {
                        translate_key_event(event, &mut translated);
                    }

                    let iflag = grid.termios.c_iflag;
                    translated.retain_mut(|byte| {
                        if check_flag(iflag, ISTRIP) {
                            *byte &= 0x7f
                        };
                        if check_flag(iflag, IUCLC) {
                            *byte = byte.to_ascii_lowercase()
                        };
                        match *byte {
                            b'\r' if check_flag(iflag, IGNCR) => return false,
                            b'\r' if check_flag(iflag, ICRNL) => *byte = b'\n',
                            b'\n' if check_flag(iflag, INLCR) => *byte = b'\r',
                            _ => {},
                        }
                        true
                    });

                    if !check_flag(grid.termios.c_lflag, ICANON) {
                        if let [byte] = translated[..] && let Some(signal) = isig_signal(&grid.termios, byte) {
                            signal_job(job.as_ref(), signal, &log)?;
                        } else if !translated.is_empty() {
                            grid.input.enqueue(&translated);
                        }
                    } else {
                        // canonical mode: ignore multi-byte escape sequences
                        if translated.starts_with(b"\x1b") && translated.len() > 1 {
                            // DON'T INJECT ESCAPE SEQUENCES INTO THE COOKED BUFFER
                        } else {
                            for &raw_byte in &translated {
                                let mut processed_byte = raw_byte;
                                let iflag = grid.termios.c_iflag;
                                let lflag = grid.termios.c_lflag;
                                let oflag = grid.termios.c_oflag;

                                let mut should_echo = false;

                                // c_iflag transformations
                                if check_flag(iflag, ISTRIP) {
                                    processed_byte &= 0x7f;
                                }

                                if check_flag(iflag, IUCLC) && processed_byte.is_ascii_uppercase() {
                                    processed_byte = processed_byte.to_ascii_lowercase();
                                }

                                if processed_byte == b'\r' {
                                    if check_flag(iflag, IGNCR) {
                                        continue; // ignore carriage return
                                    }
                                    if check_flag(iflag, ICRNL) {
                                        processed_byte = b'\n'; // \r -> \n
                                    }
                                } else if processed_byte == b'\n' {
                                    if check_flag(iflag, INLCR) {
                                        processed_byte = b'\r'; // \n -> \r
                                    }
                                }

                                // ISIG handling
                                if let Some(signal) = isig_signal(&grid.termios, processed_byte) {
                                    grid.can_buffer.clear();
                                    signal_job(job.as_ref(), signal, &log)?;
                                    continue;
                                }

                                // ECHO / ECHONL handling
                                if check_flag(lflag, ECHO) {
                                    should_echo = true;
                                } else if check_flag(lflag, ECHONL) && processed_byte == b'\n' {
                                    should_echo = true;
                                }

                                if should_echo && !matches!(processed_byte, b'\x08' | b'\x7f') {
                                    if processed_byte == b'\n' && check_flag(oflag, OPOST) && check_flag(oflag, ONLCR) {
                                        vte_parser.advance(&mut grid, &[b'\r', b'\n']);
                                    } else {
                                        vte_parser.advance(&mut grid, &[processed_byte]);
                                    }
                                }

                                // Canonical line buffer
                                match processed_byte {
                                    b'\x08' | b'\x7f' => {
                                        if let Some(_popped) = grid.can_buffer.pop() {
                                            if check_flag(lflag, ECHOE) {
                                                vte_parser.advance(&mut grid, &[b'\x08', b' ', b'\x08']);
                                            }
                                        }
                                    },
                                    b'\n' => {
                                        grid.can_buffer.push(b'\n');
                                        grid.input.enqueue(&grid.can_buffer);
                                        grid.can_buffer.clear();
                                    },
                                    other => {
                                        if grid.can_buffer.len() < INPUT_BATCH_LIMIT - 1 {
                                            grid.can_buffer.push(other);
                                        }
                                    },
                                }
                            }
                        }
                    }
                },
                _ => {},
            }
        }

        // application output
        if waiter.ready(1) {
            // give keyboard, cursor blink, and terminal control a turn under heavy output
            for _ in 0..8 {
                let packet = match output_reader.poll_packet(&from_shell, |e| e.kind == ErrorKind::WouldBlock)? {
                    Poll::Pending => break,
                    Poll::Ready(None) => break 'terminal,
                    Poll::Ready(Some(packet)) => packet,
                };

                if packet.kind != KIND_BYTES {
                    return Err(Error::invalid_encoding("Gloam expected terminal bytes from Dusk".into()));
                }

                paint_output(&mut grid, &mut vte_parser, &packet.payload);
            }
        }

        if waiter.ready(3) {
            for _ in 0..8 {
                let packet = match control_packets.poll_packet(&from_app_control, |e| e.kind == ErrorKind::WouldBlock)? {
                    Poll::Pending => break,
                    Poll::Ready(None) => break 'terminal,
                    Poll::Ready(Some(packet)) => packet,
                };

                let request = decode_request(packet.as_ref())?;
                let result = (|| -> Result<Vec<u8>, Error> {
                    if packet.display.is_some() {
                        return Err(Error::invalid_encoding("terminal request has a display".into()));
                    }

                    if request.operation == SET_TERMIOS {
                        grid.apply_termios(decode_termios(request.arguments)?);
                        return Ok(Vec::new());
                    }
                    decode_ack(request.arguments)?;

                    match request.operation {
                        GET_TERMIOS => Ok(encode_termios(&grid.termios).to_vec()),
                        GET_WINSIZE => Ok([height_chars as u16, width_chars as u16, width_cols as u16, height_rows as u16]
                            .into_iter()
                            .flat_map(u16::to_le_bytes)
                            .collect()),
                        GET_CURSOR => Ok([grid.cursor_y as u32, grid.cursor_x as u32].into_iter().flat_map(u32::to_le_bytes).collect()),
                        CLEAR => {
                            grid.clear_screen();
                            Ok(Vec::new())
                        },
                        _ => Err(Error::invalid_argument("unknown terminal operation".into())),
                    }
                })();

                let body = match &result {
                    Ok(bytes) => ReplyBody::Success(bytes),
                    Err(error) => ReplyBody::Failure { code: core::num::NonZeroU32::MIN, message: &error.message },
                };
                let reply = encode_reply(Reply { id: request.id, body })?;
                term_replies.publish_packet(PacketRef::new(KIND_REPLY, &reply), true)?;
            }
        }

        // keyboard handling and terminal escape replies can both enqueue bytes
        // flush() already retains the pending packet on WouldBlock
        if grid.input.has_pending() {
            match grid.input.flush(writer) {
                Ok(()) => {},
                Err(e) if e.kind == ErrorKind::BrokenSocket && job.is_some() => {
                    // stage zero closed stdin. the rest of its job may still be running
                    grid.input = TerminalInput::default();
                },
                Err(e) if e.kind == ErrorKind::BrokenSocket => break 'terminal,
                Err(e) => return Err(e),
            }
        }

        let session_readable = waiter.ready_with(4, Signal::READABLE);
        let session_closed = waiter.ready_with(4, Signal::PEER_CLOSED);

        if session_readable || session_closed {
            if let Some(previous) = job.take() {
                grid.input = TerminalInput::default();
                grid.can_buffer.clear();
                drop(previous.writer);

                if session_closed && let Some(group) = &previous.group {
                    let _ = group.signal(ProcSignal::Hangup);
                }

                if session_readable && !session_closed {
                    let mut release = [0u8; 1];
                    if previous.session.read(&mut release)? == 1 {
                        let _ = previous.session.write_all(&[0]);
                    }
                }
            } else {
                match accept_job_input(&accept) {
                    Ok(next) => {
                        grid.input = TerminalInput::default();
                        grid.can_buffer.clear();
                        job = Some(next);
                    },
                    Err(e) => {
                        let _ = log.write_string(format!("cannot attach job keyboard: {e}"));
                    },
                }
            }
        }
    }
    signal_job(job.as_ref(), ProcSignal::Hangup, &log)?;
    Ok(())
}

impl TerminalGrid {
    pub fn apply_termios(&mut self, new_termios: Termios) {
        let old_icanon = check_flag(self.termios.c_lflag, ICANON);
        let new_icanon = check_flag(new_termios.c_lflag, ICANON);

        self.termios = new_termios;

        if old_icanon && !new_icanon {
            self.can_buffer.clear();
        }
    }
}

fn paint_output(grid: &mut TerminalGrid, parser: &mut vte::Parser, bytes: &[u8]) {
    let oflag = grid.termios.c_oflag;
    if !check_flag(oflag, OPOST) {
        parser.advance(grid, bytes);
        return;
    }

    for &byte in bytes {
        let mut byte = byte;
        if check_flag(oflag, OLCUC) {
            byte = byte.to_ascii_uppercase();
        }

        if byte == b'\r' {
            if check_flag(oflag, OCRNL) {
                byte = b'\n';
            } else if check_flag(oflag, ONOCR) && grid.cursor_x == 0 {
                continue;
            }
        } else if byte == b'\n' && check_flag(oflag, ONLCR) {
            parser.advance(grid, b"\r\n");
            continue;
        }

        if byte == b'\n' && check_flag(oflag, ONLRET) {
            grid.cursor_x = 0;
        }

        parser.advance(grid, &[byte]);
    }
}

struct JobInput {
    session: Socket,
    writer: Socket,
    group: Option<TaskGroup>,
}

fn accept_job_input(accept: &Socket) -> Result<JobInput, Error> {
    let mut record = [0u8; 8];
    accept.read_exact(&mut record)?;

    let session_id = u32::from_le_bytes(record[..4].try_into().unwrap());
    let caller_id = u32::from_le_bytes(record[4..].try_into().unwrap());

    let session = Socket::from_handle(HandleID(session_id as usize));
    vsys::sys_close(HandleID(caller_id as usize))?;

    let (reader, writer) = Socket::new_packet_pipe()?;
    let offer = offer_handle(session.handle(), reader.handle(), AccessRights::READ)?;
    session.write_all(&(offer as u64).to_le_bytes())?;

    let mut bytes = [0u8; 8];
    session.read_exact(&mut bytes)?;
    let group = match u64::from_le_bytes(bytes) as usize {
        0 => None,
        offer => Some(TaskGroup::from_handle(accept_handle(session.handle(), offer, AccessRights::WRITE)?)),
    };

    Ok(JobInput { session, writer, group })
}

fn interrupt_job(job: &Option<JobInput>, log: &SystemLog) -> Result<(), Error> {
    if let Some(group) = job.as_ref().and_then(|job| job.group.as_ref())
        && let Err(e) = group.interrupt()
    {
        log.write_string(format!("Could not send interrupt: {e}"))?;
    }
    Ok(())
}

fn isig_signal(termios: &Termios, byte: u8) -> Option<ProcSignal> {
    if !check_flag(termios.c_lflag, ISIG) || byte == 0 {
        return None;
    }
    if byte == termios.c_cc[VINTR] {
        Some(ProcSignal::Interrupt)
    } else if byte == termios.c_cc[VQUIT] {
        Some(ProcSignal::Quit)
    } else {
        None
    }
}

fn signal_job(job: Option<&JobInput>, signal: ProcSignal, log: &SystemLog) -> Result<(), Error> {
    if let Some(group) = job.and_then(|job| job.group.as_ref())
        && let Err(e) = group.signal(signal)
    {
        log.write_string(format!("Could not send {}: {e}", signal.name()))?;
    }
    Ok(())
}
