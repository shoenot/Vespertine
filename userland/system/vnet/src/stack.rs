use alloc::format;
use alloc::rc::Rc;

use vasync::{
    Handle,
    race,
};
use vespertine_abi::packet::KIND_ITEM;
use vlink::BELL;
use vlink::client::{
    Session,
    item_of,
};
use vlink::control::{
    LinkState,
    OP_START,
};
use vstd::log::SystemLog;
use vstd::packet::Packet;
use vstd::time::get_monotonic_time;
use vstd::{
    Error,
    StdResult,
};

use crate::interface::Interface;
use crate::lwip;
use crate::notify::Notify;

const LINK: &str = "/Devices/Link0";
const NS_PER_MS: u64 = 1_000_000;

#[derive(Clone)]
pub struct Stack {
    pub handle: Handle,
    changed: Rc<Notify>,
}
impl Stack {
    pub fn new(handle: Handle) -> Self { Self { handle, changed: Rc::default() } }
    pub fn reschedule(&self) { self.changed.notify(); }
    pub fn start_link(&self, log: Rc<SystemLog>) {
        let stack = self.clone();
        self.handle.spawn(async move {
            if let Err(error) = stack.run_link(&log).await {
                let _ = log.warn(&format!("{LINK} is gone: {error}"));
            }
            stack.reschedule();
        });
    }
    pub async fn timers(&self) -> StdResult<()> {
        loop {
            let deadline = get_monotonic_time()? as u64 + u64::from(lwip::next_timeout_ms()) * NS_PER_MS;
            race(
                async {
                    self.changed.wait().await;
                    Ok(())
                },
                self.handle.sleep_until(deadline),
            )
            .await?;
            lwip::check_timeouts();
        }
    }
    /// serves one link until its driver goes away
    async fn run_link(&self, log: &Rc<SystemLog>) -> StdResult<()> {
        let Session { mut control, link, offer } = Session::connect(&self.handle, LINK).await?;
        let _ = log.info(&format!("{LINK} is {}, {} buffers", offer.mac, offer.buffers));
        let mut interface = Interface::add(link, offer.mac, offer.max_frame, Rc::clone(log))?;
        interface.post_rx(offer.buffers / 2)?;
        interface.flush()?;
        let start = control.send(OP_START, &[]).await?;

        loop {
            let wake = {
                let on_bell = async { Wake::Bell(self.handle.ready(interface.bell(), BELL).await) };
                let on_control = async { Wake::Control(control.next().await) };
                let on_output = async {
                    interface.output_queued().await;
                    Wake::Output
                };
                race(on_bell, race(on_control, on_output)).await
            };

            match wake {
                Wake::Bell(result) => {
                    result?;
                    interface.receive()?;
                },
                Wake::Control(packet) => {
                    let packet = packet?;
                    if packet.kind != KIND_ITEM {
                        return Err(Error::invalid_encoding("a reply with no request outstanding".into()));
                    }
                    let state = LinkState::decode(&item_of(&packet, start)?)?;
                    let _ = log.info(&format!("{LINK} is {state:?}"));
                    interface.set_link(state);
                },
                Wake::Output => {},
            }
            interface.flush()?;
            // a received packet can start lwIP's TCP timer, which moves the stack task's deadline
            self.reschedule();
        }
    }
}
enum Wake {
    Bell(StdResult<()>),
    Control(StdResult<Packet>),
    Output,
}
