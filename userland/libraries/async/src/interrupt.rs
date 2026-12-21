use vespertine_abi::Signal;
use vstd::StdResult;
use vstd::interrupt::Interrupt;

use crate::Handle;
use crate::readiness::Readiness;

pub struct AsyncInterrupt {
    interrupt: Interrupt,
    handle: Handle,
}

impl AsyncInterrupt {
    pub fn new(interrupt: Interrupt, handle: &Handle) -> Self { Self { interrupt, handle: handle.clone() } }

    /// waits for at least one delivery, then takes the count
    pub async fn wait(&self) -> StdResult<u64> {
        let interrupt = &self.interrupt;
        let take = || interrupt.take().map(|count| (count != 0).then_some(count));
        Readiness::new(&self.handle, interrupt.handle(), Signal::READABLE, take).await
    }
}
