use vasync::socket::AsyncSocket;
use vasync::{
    AsyncRead,
    AsyncWrite,
};
use vstd::Error;

pub fn run_async_test() -> Result<(), Error> {
    let runtime = vasync::Runtime::new(16)?;
    let handle = runtime.handle().clone();
    runtime.block_on(async move {
        let (a, b) = vstd::socket::Socket::new_pair()?;
        let (a, b) = (AsyncSocket::new(a, &handle), AsyncSocket::new(b, &handle));
        let writer = handle.clone();
        handle.spawn(async move {
            let _ = writer.sleep(100_000_000).await;
            let _ = b.write_all(b"ping").await;
        });
        let mut buf = [0u8; 4];
        let read = a.read(&mut buf).await?;
        assert_eq!(&buf[..read], b"ping");
        Ok::<(), vstd::Error>(())
    })??;
    Ok(())
}
