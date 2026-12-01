use alloc::boxed::Box;

use async_trait::async_trait;
use vespertine_abi::op::ClockOp;
use vespertine_abi::{
    AccessRights,
    Invocation,
};

use crate::executor::async_sleep::sleep_async_ns;
use crate::object::invoke::{
    InvocationError,
    InvokeContext,
};
use crate::object::obj::KernelObject;
use crate::time::get_realtime;

#[derive(Debug)]
pub struct Clock {}

#[async_trait]
impl KernelObject for Clock {
    fn type_name(&self) -> &'static str { "Clock" }

    async fn invoke(
        &self, invocation: Invocation, _calling_rights: AccessRights, ctx: InvokeContext<'_>,
    ) -> Result<usize, InvocationError> {
        match invocation {
            Invocation::Clock(ClockOp::GetTimestamp { s_ptr, ns_ptr }) => {
                let (s, ns) = get_realtime();
                unsafe {
                    ctx.write_buffer(s_ptr, &s.to_le_bytes())?;
                    ctx.write_buffer(ns_ptr, &ns.to_le_bytes())?;
                }
                Ok(0)
            },
            Invocation::Clock(ClockOp::Sleep { ns }) => {
                ctx.wait(async move {
                    sleep_async_ns(ns).await;
                    Ok(())
                })
                .await?;
                Ok(0)
            },
            _ => Err(InvocationError::UnsupportedOperation),
        }
    }
}
