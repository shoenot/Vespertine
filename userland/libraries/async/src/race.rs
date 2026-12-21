use core::future::{Future, poll_fn};
use core::pin::pin;
use core::task::Poll;

/// whichever of 'a' and 'b' finishes first, the other is dropped. 'a' wins a tie
pub async fn race<T>(a: impl Future<Output = T>, b: impl Future<Output = T>) -> T {
    let mut a = pin!(a);
    let mut b = pin!(b);
    poll_fn(|cx| {
        if let Poll::Ready(value) = a.as_mut().poll(cx) {
            return Poll::Ready(value);
        }
        b.as_mut().poll(cx)
    })
    .await
}
