use core::task::Poll;

use vespertine_abi::packet::{
    MAX_FRAME_BODY,
    MAX_SERVICE_PAYLOAD,
};
use vespertine_io::{
    IoError,
    Read,
};

use crate::Error;
use crate::packet::Packet;
use crate::packet::transport::{
    Assembly,
    FragmentDecoder,
    FrameReader,
};

pub type ServicePacketReader = PacketReader<{ MAX_FRAME_BODY as usize }>;

impl ServicePacketReader {
    pub fn service() -> Self { Self::new(MAX_SERVICE_PAYLOAD as usize) }
}

pub struct PacketReader<const N: usize> {
    frames: FrameReader<N>,
    fragments: FragmentDecoder,
    assembly: Option<Assembly>,
    owned_limit: usize,
    failed: bool,
}

impl<const N: usize> PacketReader<N> {
    pub fn new(owned_limit: usize) -> Self {
        Self { frames: FrameReader::new(), fragments: FragmentDecoder::new(), assembly: None, owned_limit, failed: false }
    }

    /// Drive a blocking transport. Nonblocking callers use poll_packet.
    pub fn read_packet<R: Read>(&mut self, source: &R) -> Result<Option<Packet>, R::Error>
    where
        R::Error: From<Error> + From<IoError>,
    {
        match self.poll_packet(source, |_| false)? {
            Poll::Ready(packet) => Ok(packet),
            Poll::Pending => unreachable!("blocking driver never classifies an error as pending"),
        }
    }

    pub(super) fn is_failed(&self) -> bool { self.failed }

    pub fn poll_packet<R: Read>(&mut self, source: &R, would_block: impl Fn(&R::Error) -> bool) -> Result<Poll<Option<Packet>>, R::Error>
    where
        R::Error: From<Error> + From<IoError>,
    {
        if self.failed {
            return Err(Error::invalid_encoding("packet reader has failed".into()).into());
        }

        let result = self.poll_inner(source, would_block);
        if result.is_err() {
            self.failed = true;
            self.assembly = None;
        }
        result
    }

    fn poll_inner<R: Read>(&mut self, source: &R, would_block: impl Fn(&R::Error) -> bool) -> Result<Poll<Option<Packet>>, R::Error>
    where
        R::Error: From<Error> + From<IoError>,
    {
        loop {
            let frame = match self.frames.poll_frame(source, &would_block)? {
                Poll::Pending => return Ok(Poll::Pending),
                Poll::Ready(None) => {
                    self.fragments.finish_at_eof()?;
                    return Ok(Poll::Ready(None));
                },
                Poll::Ready(Some(frame)) => frame,
            };

            let chunk = self.fragments.accept(frame)?;

            if let Some(prefix) = chunk.start {
                self.assembly = Some(Assembly::new(chunk.kind, prefix, self.owned_limit)?);
            }

            let assembly = self.assembly.as_mut().ok_or_else(|| Error::invalid_encoding("missing packet assembly".into()))?;
            assembly.append(&chunk);

            if chunk.end {
                let assembly = self.assembly.take().unwrap();
                return Ok(Poll::Ready(Some(assembly.finish()?)));
            }
        }
    }
}
