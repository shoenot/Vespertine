use alloc::string::String;
use alloc::vec::Vec;

use vstd::{
    Error,
    ErrorKind,
    StdResult,
};

#[allow(async_fn_in_trait)]
pub trait AsyncRead {
    async fn read(&self, buf: &mut [u8]) -> StdResult<usize>;

    async fn read_to_end(&self) -> StdResult<Vec<u8>> {
        let mut bytes = Vec::new();
        let mut buf = [0u8; 4096];
        loop {
            let count = self.read(&mut buf).await?;
            if count == 0 {
                return Ok(bytes);
            };
            bytes.extend_from_slice(&buf[..count]);
        }
    }

    async fn read_to_string(&self) -> StdResult<String> {
        let bytes = self.read_to_end().await?;
        String::from_utf8(bytes).map_err(|_| Error::invalid_encoding("stream contains invalid UTF-8".into()))
    }

    async fn read_exact(&self, buf: &mut [u8]) -> StdResult<()> {
        if self.read_exact_or_eof(buf).await? { Ok(()) } else { Err(Error::end_of_stream("unexpected end of stream".into())) }
    }

    async fn read_exact_or_eof(&self, mut buf: &mut [u8]) -> StdResult<bool> {
        let expected = buf.len();

        while !buf.is_empty() {
            let count = self.read(buf).await?;
            if count == 0 {
                if buf.len() == expected {
                    return Ok(false);
                }
                return Err(Error::end_of_stream("unexpected end of stream".into()));
            }
            buf = &mut buf[count..];
        }

        Ok(true)
    }
}

#[allow(async_fn_in_trait)]
pub trait AsyncWrite {
    async fn write(&self, buf: &[u8]) -> StdResult<usize>;

    async fn write_all(&self, mut buf: &[u8]) -> StdResult<()> {
        while !buf.is_empty() {
            let written = self.write(buf).await?;
            if written == 0 {
                return Err(Error::new(ErrorKind::WriteZero, "stream accepted no bytes".into()));
            }
            buf = &buf[written..];
        }
        Ok(())
    }

    async fn write_string(&self, s: String) -> StdResult<()> {
        let bytes = s.as_bytes();
        self.write_all(bytes).await
    }
}
