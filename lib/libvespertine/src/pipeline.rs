use crate::Status;
use alloc::boxed::Box;
use core::cell::Cell;
use core::ffi::c_int;
use core::ptr;
use core::task::Poll;

use vespertine_abi::packet::{
    HEADER_LEN,
    KIND_BYTES,
    PUBLISH_HAS_DISPLAY,
    PUBLISH_NONBLOCK,
    START_PREFIX_LEN,
};
use vespertine_abi::{
    HandleID,
    Invocation,
    SocketOp,
    SysError,
};
use vespertine_io::Read;
use vpacket::packet::{
    Packet,
    PipelineReadError,
    PipelineReader,
};

use crate::service::{
    BorrowedSocket,
    TransportError,
};

unsafe extern "C" {
    /// Resolve the current descriptor and share the cursor and O_NONBLOCK with
    /// read() and dup aliases. Return an errno value, or zero on success.
    /// A successful NULL *out is EOF. EINVAL at a partially consumed byte
    /// projection leaves the cursor in place. The caller destroys each item.
    pub fn vespertine_packet_read(fd: c_int, out: *mut *mut Packet) -> c_int;

    /// Publish the entire item, including schema declarations and display.
    /// Returns an errno value, or zero on success. The caller retains the item.
    pub fn vespertine_packet_write(fd: c_int, packet: *const Packet) -> c_int;
}

const INPUT_PACKET_LIMIT: usize = 8 * 1024 * 1024;

const OUTPUT_CHUNK_LIMIT: usize = 32 * 1024;

pub struct ByteReader {
    source: BorrowedSocket,
    reader: PipelineReader,
    eof: bool,
    deferred_error: Option<SysError>,
}

/// The caller owns source and keeps it open until the reader is destroyed
/// use one reader per stream and serialize reads and destruction
/// use a blocking socket with vespertine_byte_reader_read
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vespertine_byte_reader_create(source: usize, out: *mut *mut ByteReader) -> Status {
    if out.is_null() || !out.is_aligned() {
        return SysError::InvalidPointer as u32;
    }
    unsafe { out.write(ptr::null_mut()) };

    if source == 0 {
        return SysError::InvalidHandle as u32;
    }

    let reader = Box::new(ByteReader {
        source: BorrowedSocket(HandleID(source)),
        reader: PipelineReader::new(INPUT_PACKET_LIMIT),
        eof: false,
        deferred_error: None,
    });

    unsafe { out.write(Box::into_raw(reader)) };
    SysError::Success as u32
}

/// A nonzero capacity requires a writable buffer of that size
/// on success, *out read is the number of bytes copied
/// with nonzero capacity a successful zero count means EOF
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vespertine_byte_reader_read(
    reader: *mut ByteReader,
    buffer: *mut u8,
    capacity: usize,
    out_read: *mut usize,
) -> Status {
    if out_read.is_null() || !out_read.is_aligned() {
        return SysError::InvalidPointer as u32;
    }
    unsafe { out_read.write(0) };

    if reader.is_null() || !reader.is_aligned() || (capacity != 0 && buffer.is_null()) {
        return SysError::InvalidPointer as u32;
    }
    if capacity > isize::MAX as usize {
        return SysError::InvalidArgument as u32;
    }
    if capacity == 0 {
        return SysError::Success as u32;
    }

    let reader = unsafe { &mut *reader };
    if let Some(error) = reader.deferred_error.take() {
        reader.reader.finish_byte_read();
        return error as u32;
    }
    if reader.eof {
        reader.reader.finish_byte_read();
        return SysError::Success as u32;
    }

    // c read buffers can be uninitialized so initialize the bytes that will be reported to the caller
    let mut scratch = [0u8; OUTPUT_CHUNK_LIMIT];
    let capacity = capacity.min(scratch.len());

    match reader.reader.read_bytes(&reader.source, &mut scratch[..capacity]) {
        Ok(count) => {
            unsafe {
                ptr::copy_nonoverlapping(scratch.as_ptr(), buffer, count);
                out_read.write(count);
            }
            SysError::Success as u32
        },
        Err(error) => pipeline_error(error) as u32,
    }
}

/// Cursor state after a try. RETRY means the wire budget expired and the
/// caller may immediately run another pass after releasing its reader lock.
/// NEEDS_INPUT means further progress requires another socket read.
#[repr(u8)]
pub enum ReaderState {
    NeedsInput,
    Readable,
    Error,
    Retry,
}

// One pass can decode a full ordinary byte write, including its framing
// Larger items and metadata chains can resume after releasing the input lock
const PROBE_WIRE_BYTES: usize = OUTPUT_CHUNK_LIMIT + HEADER_LEN + START_PREFIX_LEN;

struct TrySocket {
    handle: HandleID,
    budget: Cell<usize>,
}

impl Read for TrySocket {
    type Error = TransportError;

    fn read(&self, dst: &mut [u8]) -> Result<usize, Self::Error> {
        let remaining = self.budget.get();
        if remaining == 0 {
            return Err(TransportError(SysError::WouldBlock));
        }
        let op = Invocation::Socket(SocketOp::TryRead { buffer_ptr: dst.as_mut_ptr() as usize, len: dst.len().min(remaining) });
        let count = vsys::sys_invoke(self.handle, &op).map_err(TransportError)?;
        self.budget.set(remaining - count);
        Ok(count)
    }
}

/// A zero capacity probes without consuming projected bytes or errors.
/// READABLE includes EOF. For a consuming call, out_state describes what
/// remains after the returned bytes or error have been delivered.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vespertine_byte_reader_try(
    reader: *mut ByteReader,
    buffer: *mut u8,
    capacity: usize,
    out_read: *mut usize,
    out_state: *mut ReaderState,
) -> Status {
    if out_read.is_null() || !out_read.is_aligned() || out_state.is_null() {
        return SysError::InvalidPointer as u32;
    }
    unsafe {
        out_read.write(0);
        out_state.write(ReaderState::NeedsInput);
    }
    if reader.is_null() || !reader.is_aligned() || (capacity != 0 && buffer.is_null()) {
        return SysError::InvalidPointer as u32;
    }
    if capacity > isize::MAX as usize {
        return SysError::InvalidArgument as u32;
    }

    let reader = unsafe { &mut *reader };
    let probe = capacity == 0;
    if let Some(error) = reader.deferred_error {
        if !probe {
            reader.deferred_error = None;
            reader.reader.finish_byte_read();
        }
        if probe || reader.reader.has_pending_error() {
            unsafe { out_state.write(ReaderState::Error) };
        }
        return error as u32;
    }
    if reader.eof {
        if !probe {
            reader.reader.finish_byte_read();
        }
        unsafe { out_state.write(ReaderState::Readable) };
        return SysError::Success as u32;
    }

    // bound the work done with the description lock held
    let source = TrySocket { handle: reader.source.0, budget: Cell::new(PROBE_WIRE_BYTES) };
    let error = match reader.reader.poll_bytes(&source, |error| error.0 == SysError::WouldBlock) {
        Ok(Poll::Pending) => {
            if source.budget.get() == 0 {
                unsafe { out_state.write(ReaderState::Retry) };
            }
            return SysError::WouldBlock as u32;
        },
        Ok(Poll::Ready(false)) => {
            reader.eof = true;
            if !probe {
                reader.reader.finish_byte_read();
            }
            unsafe { out_state.write(ReaderState::Readable) };
            return SysError::Success as u32;
        },
        Ok(Poll::Ready(true)) => {
            if !probe {
                let count = reader.reader.consume_bytes(capacity, |src| unsafe {
                    ptr::copy_nonoverlapping(src.as_ptr(), buffer, src.len());
                });
                unsafe { out_read.write(count) };
            }
            if reader.reader.pending_bytes() != 0 {
                unsafe { out_state.write(ReaderState::Readable) };
            }
            return SysError::Success as u32;
        },
        Err(error) => pipeline_error(error),
    };

    if probe {
        reader.deferred_error = Some(error);
    } else {
        reader.reader.finish_byte_read();
    }
    if probe || reader.reader.has_pending_error() {
        unsafe { out_state.write(ReaderState::Error) };
    }
    error as u32
}

fn pipeline_error(error: PipelineReadError<TransportError>) -> SysError {
    match error {
        PipelineReadError::Transport(TransportError(error)) => error,
        PipelineReadError::Projection(error) => TransportError::from(error).0,
        PipelineReadError::Upstream(_) => SysError::Io,
        PipelineReadError::MidItem => SysError::InvalidArgument,
    }
}

impl ByteReader {
    fn cursor_state(&self) -> ReaderState {
        if self.deferred_error.is_some() || self.reader.has_pending_error() {
            ReaderState::Error
        } else if self.eof || self.reader.pending_bytes() != 0 {
            ReaderState::Readable
        } else {
            ReaderState::NeedsInput
        }
    }

    fn try_item(&mut self) -> (Result<Option<Packet>, SysError>, ReaderState) {
        if !self.reader.has_skipped_items() {
            if let Some(error) = self.deferred_error.take() &&
                !self.reader.has_held_item()
            {
                return (Err(error), self.cursor_state());
            }
        }

        let source = TrySocket { handle: self.source.0, budget: Cell::new(PROBE_WIRE_BYTES) };
        let result = match self.reader.poll_item(&source, |error| error.0 == SysError::WouldBlock) {
            Ok(Poll::Pending) => {
                let state = if source.budget.get() == 0 { ReaderState::Retry } else { ReaderState::NeedsInput };
                return (Err(SysError::WouldBlock), state);
            },
            Ok(Poll::Ready(packet)) => {
                self.eof = packet.is_none();
                Ok(packet)
            },
            Err(error) => Err(pipeline_error(error)),
        };
        (result, self.cursor_state())
    }
}

// Internal bridge to mlibc's fd and open-description layer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vespertine_byte_reader_try_item(
    reader: *mut ByteReader,
    out: *mut *mut Packet,
    out_state: *mut ReaderState,
) -> Status {
    if out.is_null() || !out.is_aligned() || out_state.is_null() {
        return SysError::InvalidPointer as u32;
    }
    unsafe {
        out.write(ptr::null_mut());
        out_state.write(ReaderState::NeedsInput);
    }
    if reader.is_null() || !reader.is_aligned() {
        return SysError::InvalidPointer as u32;
    }

    let (result, state) = unsafe { &mut *reader }.try_item();
    unsafe { out_state.write(state) };
    match result {
        Ok(packet) => {
            let packet = packet.map_or(ptr::null_mut(), |packet| Box::into_raw(Box::new(packet)));
            unsafe { out.write(packet) };
            SysError::Success as u32
        },
        Err(error) => error as u32,
    }
}

#[repr(C)]
pub struct PacketView {
    kind: u16,
    payload: *const u8,
    payload_len: usize,
    display: *const u8,
    display_len: usize,
}

/// Pointers borrow storage from the item until it is destroyed. A NULL display
/// means absent; a non-NULL zero-length display means explicitly empty.
/// The display is UTF-8 with an explicit length.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vespertine_packet_view(packet: *const Packet, out: *mut PacketView) -> Status {
    if packet.is_null() || !packet.is_aligned() || out.is_null() || !out.is_aligned() {
        return SysError::InvalidPointer as u32;
    }

    let packet = unsafe { &*packet };
    let (display, display_len) = packet.display.as_ref().map_or((ptr::null(), 0), |display| (display.as_ptr(), display.len()));
    unsafe {
        out.write(PacketView {
            kind: packet.kind,
            payload: packet.payload.as_ptr(),
            payload_len: packet.payload.len(),
            display,
            display_len,
        });
    }
    SysError::Success as u32
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn vespertine_packet_destroy(packet: *mut Packet) {
    if !packet.is_null() {
        drop(unsafe { Box::from_raw(packet) });
    }
}

// Internal bridge to mlibc; the caller pins the output description.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vespertine_publish_item(sink: usize, packet: *const Packet, nonblocking: u8) -> Status {
    if packet.is_null() || !packet.is_aligned() {
        return SysError::InvalidPointer as u32;
    }

    let packet = unsafe { &*packet };
    let mut flags = if nonblocking != 0 { PUBLISH_NONBLOCK } else { 0 };
    let (display_ptr, display_len) = match &packet.display {
        Some(display) => {
            flags |= PUBLISH_HAS_DISPLAY;
            (display.as_ptr() as usize, display.len())
        },
        None => (0, 0),
    };
    match vsys::sys_publish_packet(
        HandleID(sink),
        packet.kind,
        flags,
        display_ptr,
        display_len,
        packet.payload.as_ptr() as usize,
        packet.payload.len(),
    ) {
        Ok(_) => SysError::Success as u32,
        Err(error) => error as u32,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn vespertine_byte_reader_destroy(reader: *mut ByteReader) {
    if !reader.is_null() {
        drop(unsafe { Box::from_raw(reader) });
    }
}

const PIPE_BUF: usize = 4096;

#[unsafe(no_mangle)]
pub unsafe extern "C" fn vespertine_publish_bytes(
    sink: usize,
    buffer: *const u8,
    length: usize,
    nonblocking: u8,
    out_written: *mut usize,
) -> Status {
    if out_written.is_null() || !out_written.is_aligned() {
        return SysError::InvalidPointer as u32;
    }
    unsafe { out_written.write(0) };

    if sink == 0 {
        return SysError::InvalidHandle as u32;
    }
    if length == 0 {
        return SysError::Success as u32;
    }
    if buffer.is_null() {
        return SysError::InvalidPointer as u32;
    }

    let flags = if nonblocking != 0 { PUBLISH_NONBLOCK } else { 0 };
    let publish = |count| vsys::sys_publish_packet(HandleID(sink), KIND_BYTES, flags, 0, 0, buffer as usize, count).map(|_| count);

    let result = match publish(length.min(OUTPUT_CHUNK_LIMIT)) {
        Err(SysError::WouldBlock) if nonblocking != 0 && length > PIPE_BUF => publish(1),
        result => result,
    };

    match result {
        Ok(count) => {
            unsafe { out_written.write(count) };
            SysError::Success as u32
        },
        Err(error) => error as u32,
    }
}
