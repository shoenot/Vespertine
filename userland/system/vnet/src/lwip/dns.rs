use alloc::ffi::CString;
use alloc::rc::Rc;
use core::cell::RefCell;
use core::ffi::{
    c_char,
    c_void,
};
use core::future::Future;
use core::net::Ipv4Addr;
use core::pin::Pin;
use core::task::{
    Context,
    Poll,
    Waker,
};

use super::{
    TransportError,
    raw,
};
use crate::interface::as_ipv4;
use crate::lwip::LwIPResult;
use crate::stack::Stack;

#[derive(Default)]
struct State {
    result: Option<LwIPResult<Ipv4Addr>>,
    waker: Option<Waker>,
}

pub struct Lookup {
    state: Rc<RefCell<State>>,
}

impl Future for Lookup {
    type Output = LwIPResult<Ipv4Addr>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let mut state = self.state.borrow_mut();

        if let Some(result) = state.result.take() {
            return Poll::Ready(result);
        }

        state.waker = Some(cx.waker().clone());
        Poll::Pending
    }
}

unsafe extern "C" fn found(_name: *const c_char, addr: *const raw::ip_addr_t, arg: *mut c_void) {
    // SAFETY: resolve_ipv4 gives lwIP one strong reference
    // lwIP invokes this callback once for an outstanding request
    let state = unsafe { Rc::from_raw(arg.cast::<RefCell<State>>()) };

    let result = unsafe { addr.as_ref() }.and_then(as_ipv4).ok_or(TransportError::HostNotFound);

    let waker = {
        let mut state = state.borrow_mut();
        state.result = Some(result);
        state.waker.take()
    };

    if let Some(waker) = waker {
        waker.wake();
    }
}

pub fn resolve_ipv4(hostname: &str, stack: &Stack) -> LwIPResult<Lookup> {
    let hostname = CString::new(hostname).map_err(|_| TransportError::InvalidHost)?;
    let state = Rc::new(RefCell::new(State::default()));
    let arg = Rc::into_raw(Rc::clone(&state));

    let mut address = unsafe { core::mem::zeroed::<raw::ip_addr_t>() };
    let status = unsafe {
        raw::dns_gethostbyname_addrtype(
            hostname.as_ptr(),
            &mut address,
            Some(found),
            arg.cast_mut().cast(),
            raw::LWIP_DNS_ADDRTYPE_IPV4 as u8,
        )
    };

    if status == raw::ERR_INPROGRESS as raw::err_t {
        stack.reschedule();
        return Ok(Lookup { state });
    }

    drop(unsafe { Rc::from_raw(arg) });

    match i32::from(status) {
        raw::ERR_OK => {},
        raw::ERR_MEM => return Err(TransportError::Exhausted),
        raw::ERR_VAL => return Err(TransportError::Unreachable),
        _ => return Err(TransportError::Internal),
    }
    let address = as_ipv4(&address).ok_or(TransportError::HostNotFound)?;

    state.borrow_mut().result = Some(Ok(address));
    Ok(Lookup { state })
}
