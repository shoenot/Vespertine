use alloc::sync::Arc;
use alloc::vec::Vec;

use vespertine_abi::app::termios::{
    ISIG,
    Termios,
};
use vespertine_abi::{
    ProcSignal,
    ProcSignalSet,
    Signal,
};
use vrt::mutex::Mutex;
use vrt::thread;
use vstd::notifications::Notifications;
use vstd::term::{
    enable_signals,
    get_terminfo,
    set_terminfo,
};
use vstd::{
    Error,
    Process,
};
use vsys::sys_wait;

use crate::terminal::terminal_println;

#[derive(Clone)]
pub struct Foreground {
    inbox: Arc<Notifications>,
    targets: Arc<Mutex<Vec<Arc<Process>>>>,
}

impl Foreground {
    pub fn start() -> Result<Self, Error> {
        let caught = ProcSignalSet::of(ProcSignal::Interrupt);
        let foreground = Self { inbox: Arc::new(Notifications::claim(caught)?), targets: Arc::new(Mutex::new(Vec::new())) };

        let worker = foreground.clone();
        thread::spawn(move || {
            if let Err(e) = worker.forward_interrupts() {
                terminal_println!("dusk: interrupt worker stopped: {e}");
            }
        })?
        .detach();

        Ok(foreground)
    }

    pub fn forward_interrupts(&self) -> Result<(), Error> {
        loop {
            sys_wait(self.inbox.handle(), Signal::READABLE)?;

            let targets = {
                let targets = self.targets.lock();
                let Some(pending) = self.inbox.try_take()? else {
                    continue;
                };
                if !pending.contains(ProcSignal::Interrupt) {
                    continue;
                }
                targets.clone()
            };

            for process in targets {
                if let Err(e) = process.send_interrupt() {
                    terminal_println!("dusk: cannot interrupt foreground process: {e}");
                }
            }
        }
    }

    pub fn begin(&self, procs: Vec<Arc<Process>>) -> Result<(), Error> {
        self.finish()?;
        *self.targets.lock() = procs;

        if let Err(e) = enable_signals() {
            self.targets.lock().clear();
            return Err(e);
        }

        Ok(())
    }

    pub fn finish(&self) -> Result<(), Error> {
        let mut mode = Termios::default();
        mode.c_lflag &= !ISIG;

        let res = set_terminfo(mode).and_then(|_| get_terminfo());
        let mut targets = self.targets.lock();
        targets.clear();
        res?;
        self.inbox.try_take()?;

        Ok(())
    }
}
