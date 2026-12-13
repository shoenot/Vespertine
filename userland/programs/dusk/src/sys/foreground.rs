use alloc::sync::Arc;

use vespertine_abi::app::termios::{
    ISIG,
    Termios,
};
use vespertine_abi::{
    ProcSignal,
    ProcSignalSet,
};
use vstd::Error;
use vstd::notifications::Notifications;
use vstd::term::{
    enable_signals,
    get_terminfo,
    set_terminfo,
};

#[derive(Clone)]
pub struct Foreground {
    _ignored: Arc<Notifications>,
}

impl Foreground {
    pub fn start() -> Result<Self, Error> {
        let ignored = Notifications::claim(ProcSignalSet::of(ProcSignal::Interrupt))?;
        Ok(Self { _ignored: Arc::new(ignored) })
    }

    pub fn begin(&self) -> Result<(), Error> { enable_signals() }

    pub fn finish(&self) -> Result<(), Error> {
        let mut mode = Termios::default();
        mode.c_lflag &= !ISIG;
        set_terminfo(mode).and_then(|_| get_terminfo())?;
        Ok(())
    }
}
