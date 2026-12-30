use std::rc::Rc;
use std::cell::RefCell;
use std::collections::BTreeSet;
use std::convert::Infallible;

use vespertine_abi::{
    AccessRights as R,
    Signal,
};
use vstd::fs::{
    open_directory_from,
    read_dir,
    watch,
};
use vstd::{
    Error,
    ErrorKind,
    StdResult,
    env,
};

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
use crate::interface::Interface;
use crate::lwip;
use crate::notify::Notify;

const LINKS: &str = "/Devices/Network";
const NS_PER_MS: u64 = 1_000_000;
const RECONNECT_DELAY_NS: u64 = 1_000 * NS_PER_MS;

#[derive(Clone)]
pub struct Stack {
    pub handle: Handle,
    changed: Rc<Notify>,
    links: Rc<RefCell<BTreeSet<String>>>,
}
impl Stack {
    pub fn new(handle: Handle) -> Self { Self { handle, changed: Rc::default(), links: Rc::default() } }

    pub async fn watch_links(&self, log: Rc<SystemLog>) -> StdResult<()> {
        let directory = vstd::Handle::from_id(open_directory_from(LINKS, env::root(), env::cwd(), R::TRAVERSE | R::LIST, R::new())?);
        let listing = watch(directory.id())?;
        loop {
            for entry in read_dir(listing.id())? {
                let name = entry?.name;
                if self.links.borrow_mut().insert(name.clone()) {
                    let (stack, log) = (self.clone(), Rc::clone(&log));
                    self.handle.spawn(async move { stack.keep_link(name, &log).await });
                }
            }
            self.handle.ready(listing.id(), Signal::READABLE).await?;
        }
    }

    /// reconnects for as long as the link has an entry
    async fn keep_link(&self, name: String, log: &Rc<SystemLog>) {
        let path = format!("{LINKS}/{name}");
        loop {
            let Err(error) = self.run_link(&path, log).await;
            self.reschedule();
            if error.kind == ErrorKind::NotFound {
                break;
            }
            let _ = log.warn(&format!("{path} disconnected: {error}"));
            if self.handle.sleep(RECONNECT_DELAY_NS).await.is_err() {
                break;
            }
        }
        self.links.borrow_mut().remove(&name);
        let _ = log.info(&format!("{path} was removed"));
    }

    pub fn reschedule(&self) { self.changed.notify(); }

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
    async fn run_link(&self, path: &str, log: &Rc<SystemLog>) -> StdResult<Infallible> {
        let Session { mut control, link, offer } = Session::connect(&self.handle, path).await?;
        let _ = log.info(&format!("{path} is {}, {} buffers", offer.mac, offer.buffers));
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
                    let _ = log.info(&format!("{path} is {state:?}"));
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
