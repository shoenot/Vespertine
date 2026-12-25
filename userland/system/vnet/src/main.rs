
extern crate alloc;

mod connection;
mod interface;
mod limits;
mod lwip;
mod notify;
mod service;
mod session;
mod stack;

use alloc::rc::Rc;
use alloc::string::ToString;

use limits::MAX_SESSIONS;
use vasync::{
    Handle,
    Runtime,
    race,
};
use vlibc as _;
use vstd::log::SystemLog;
use vstd::{
    StdResult,
    ready,
};
const PENDING_WAITS: usize = 2 * MAX_SESSIONS + 16;

fn main() {
    let log = Rc::new(SystemLog::connect());
    if let Err(error) = run(&log) {
        let _ = log.error(&error.to_string());
        std::process::exit(1);
    }
}

fn run(log: &Rc<SystemLog>) -> StdResult<()> {
    lwip::init();
    let runtime = Runtime::new(PENDING_WAITS)?;
    runtime.block_on(run_stack(runtime.handle().clone(), Rc::clone(log)))?
}

async fn run_stack(handle: Handle, log: Rc<SystemLog>) -> StdResult<()> {
    let stack = stack::Stack::new(handle.clone());
    let accept = service::publish(&handle)?;
    stack.start_link(Rc::clone(&log));
    ready::announce()?;
    // Losing a link is recoverable. Losing either essential loop ends the service.
    race(stack.timers(), service::serve(handle, accept, stack.clone(), log)).await
}
