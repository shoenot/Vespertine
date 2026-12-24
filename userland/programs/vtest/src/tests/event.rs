use vespertine_abi::Signal;
use vstd::Error;
use vstd::event::Event;
use vstd::proc::wait_until;

/// two sides can share an event without losing each other's bits
pub fn event_test() -> Result<(), Error> {
    let event = Event::create()?;
    // a deadline of 0 reports what is raised without blocking
    let raised = || wait_until(event.handle(), Signal::USER_0 | Signal::USER_1 | Signal::USER_2, 0);

    event.update(Signal::USER_0, Signal::new())?;
    event.update(Signal::USER_1, Signal::new())?;
    assert_eq!(raised()?.bits(), (Signal::USER_0 | Signal::USER_1).bits());

    event.update(Signal::new(), Signal::USER_0)?;
    assert_eq!(raised()?.bits(), Signal::USER_1.bits());

    // 'set' wins over 'clear', which is what lets set_state replace everything
    event.set_state(Signal::USER_2)?;
    assert_eq!(raised()?.bits(), Signal::USER_2.bits());
    Ok(())
}
