use vespertine_abi::tag::CAP_READY;
use vespertine_abi::{
    Invocation,
    Signal,
};
use vsys::{
    sys_close,
    sys_invoke,
};

use crate::{
    Error,
    env,
};

/// the signal a provider sets on its readiness event
pub const SIGNAL: Signal = Signal::USER_0;

/// does nothing without a readiness grant
pub fn announce() -> Result<(), Error> {
    let Some(grant) = env::capability(CAP_READY) else { return Ok(()) };
    sys_invoke(grant.id, &Invocation::SetEvent { signals: SIGNAL })?;
    let _ = sys_close(grant.id);
    Ok(())
}
