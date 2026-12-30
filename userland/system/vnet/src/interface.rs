use std::rc::Rc;
use std::cell::RefCell;
use std::ffi::c_char;
use std::net::{
    Ipv4Addr,
    Ipv6Addr,
};
use std::ptr::NonNull;

use vespertine_abi::HandleID;
use vlink::BUFFER_LEN;
use vlink::control::{
    LinkState,
    MacAddress,
};
use vlink::stack::StackEnd;
use vstd::log::SystemLog;
use vstd::{
    Error,
    StdResult,
};

use crate::lwip::{
    ERR_IF,
    ERR_MEM,
    OK,
    Pbuf,
    raw,
};
use crate::notify::Notify;

/// what lwIP's callbacks reach through 'netif.state'
struct Shared {
    /// borrowed by 'linkoutput', so never held across a call into lwIP
    link: RefCell<StackEnd>,
    output: Notify,
    mac: MacAddress,
    mtu: u16,
    log: Rc<SystemLog>,
}

pub fn ipv4(addr: u32) -> Ipv4Addr { Ipv4Addr::from(addr.to_ne_bytes()) }

pub fn as_ipv4(address: &raw::ip_addr_t) -> Option<Ipv4Addr> {
    if address.type_ != raw::IPADDR_TYPE_V4 as u8 {
        return None;
    }

    // SAFETY: addr type matches IPADDR_TYPE_V4
    Some(ipv4(unsafe { address.u_addr.ip4.addr }))
}

pub fn from_ipv4(address: Ipv4Addr) -> raw::ip_addr_t {
    // SAFETY: zeroed ipv4
    let mut raw = unsafe { core::mem::zeroed::<raw::ip_addr_t>() };
    raw.type_ = raw::IPADDR_TYPE_V4 as u8;
    raw.u_addr.ip4.addr = u32::from_ne_bytes(address.octets());
    raw
}

pub fn as_ipv6(address: &raw::ip_addr_t) -> Option<Ipv6Addr> {
    if address.type_ != raw::IPADDR_TYPE_V6 as u8 {
        return None;
    }

    // SAFETY: addr type matches IPADDR_TYPE_V6
    let words: [u32; 4] = unsafe { address.u_addr.ip6.addr };
    let mut octets = [0u8; 16];
    for (chunk, word) in octets.chunks_exact_mut(4).zip(words) {
        chunk.copy_from_slice(&word.to_ne_bytes());
    }

    Some(Ipv6Addr::from(octets))
}

/// one Ethernet interface, backed by a driver's link
pub struct Interface {
    netif: NonNull<raw::netif>,
    shared: Rc<Shared>,
    frames: Vec<Pbuf>,
}

unsafe fn shared<'a>(netif: *mut raw::netif) -> &'a Shared { unsafe { &*(*netif).state.cast::<Shared>() } }

/// lwIP's init hook, called once from inside netif_add
unsafe extern "C" fn init(netif: *mut raw::netif) -> raw::err_t {
    let shared = unsafe { shared(netif) };
    let netif = unsafe { &mut *netif };
    netif.name = [b'e' as c_char, b'n' as c_char];
    netif.hwaddr = shared.mac.0;
    netif.hwaddr_len = raw::ETH_HWADDR_LEN as u8;
    netif.mtu = shared.mtu;
    netif.flags =
        (raw::NETIF_FLAG_BROADCAST | raw::NETIF_FLAG_ETHARP | raw::NETIF_FLAG_ETHERNET | raw::NETIF_FLAG_IGMP | raw::NETIF_FLAG_MLD6) as u8;
    netif.output = Some(raw::etharp_output);
    netif.output_ip6 = Some(raw::ethip6_output);
    netif.linkoutput = Some(linkoutput);
    OK
}

/// sends one frame. lwIP keeps ownership of 'pbuf'
unsafe extern "C" fn linkoutput(netif: *mut raw::netif, pbuf: *mut raw::pbuf) -> raw::err_t {
    let shared = unsafe { shared(netif) };
    let len = usize::from(unsafe { (*pbuf).tot_len });
    if len > BUFFER_LEN {
        return ERR_IF;
    }
    let mut link = shared.link.borrow_mut();
    if link.collect().is_err() {
        return ERR_IF;
    }
    let Some(buffer) = link.allocate() else { return ERR_MEM };
    let mut bytes = [0u8; BUFFER_LEN];
    unsafe { raw::pbuf_copy_partial(pbuf, bytes.as_mut_ptr().cast(), len as u16, 0) };
    match link.send(buffer, &bytes[..len]) {
        Ok(()) => {
            shared.output.notify();
            OK
        },
        Err(_) => ERR_IF,
    }
}

/// logs each IPv4 address the interface takes, DHCP's included
unsafe extern "C" fn status_changed(netif: *mut raw::netif) {
    let (shared, netif) = unsafe { (shared(netif), &*netif) };
    let (address, netmask, gateway) = unsafe { (netif.ip_addr.u_addr.ip4.addr, netif.netmask.u_addr.ip4.addr, netif.gw.u_addr.ip4.addr) };
    if address != 0 {
        let message = format!("{} has {}/{} via {}", shared.mac, ipv4(address), ipv4(netmask), ipv4(gateway));
        let _ = shared.log.info(&message);
    }
}

impl Interface {
    pub fn add(link: StackEnd, mac: MacAddress, max_frame: usize, log: Rc<SystemLog>) -> StdResult<Self> {
        let mtu = max_frame
            .checked_sub(raw::SIZEOF_ETH_HDR as usize)
            .and_then(|mtu| u16::try_from(mtu).ok())
            .ok_or_else(|| Error::invalid_argument(format!("{max_frame}-byte frames have no room for IP")))?;
        let shared = Rc::new(Shared { link: RefCell::new(link), output: Notify::default(), mac, mtu, log });
        let netif = NonNull::from(Box::leak(Box::new(unsafe { core::mem::zeroed::<raw::netif>() })));
        let state = Rc::as_ptr(&shared).cast_mut().cast();

        let added = unsafe { raw::netif_add_noaddr(netif.as_ptr(), state, Some(init), Some(raw::ethernet_input)) };
        if added.is_null() {
            drop(unsafe { Box::from_raw(netif.as_ptr()) });
            return Err(Error::io("lwIP refused the interface".into()));
        }
        let interface = Self { netif, shared, frames: Vec::new() };
        let netif = interface.netif.as_ptr();
        unsafe {
            raw::netif_set_status_callback(netif, Some(status_changed));
            raw::netif_create_ip6_linklocal_address(netif, 1);
            if raw::netif_default.is_null() {
                raw::netif_set_default(netif);
            }
            raw::netif_set_up(netif);
            if raw::dhcp_start(netif) != OK {
                return Err(Error::io("lwIP couldn't start DHCP".into()));
            }
        }
        Ok(interface)
    }

    pub fn bell(&self) -> HandleID { self.shared.link.borrow().stack_bell().handle() }

    /// finishes once lwIP has queued a frame since the last wait finished
    pub fn output_queued(&self) -> impl Future<Output = ()> + '_ { self.shared.output.wait() }

    /// gives 'count' spare buffers to the driver to receive into
    pub fn post_rx(&self, count: u32) -> StdResult<()> {
        let mut link = self.shared.link.borrow_mut();
        for _ in 0..count {
            let buffer =
                link.allocate().ok_or_else(|| Error::invalid_argument(format!("the link has fewer than {count} spare buffers")))?;
            link.post_rx(buffer)?;
        }
        Ok(())
    }

    /// feeds every received frame to lwIP, putting each buffer straight back up for receiving
    pub fn receive(&mut self) -> StdResult<()> {
        // copied out first: lwIP answers some frames from inside 'input', which borrows the link to send
        let frames = &mut self.frames;
        {
            let mut link = self.shared.link.borrow_mut();
            link.clear_bell()?;
            link.collect()?;
            let mut bytes = [0u8; BUFFER_LEN];
            while let Some(frame) = link.next_received() {
                // an empty pool drops the frame, as a full ring would in hardware
                if let Some(pbuf) = Pbuf::copy_of(link.pool().read(frame, &mut bytes)) {
                    frames.push(pbuf);
                }
                link.post_rx(frame.buffer())?;
            }
        }
        let netif = self.netif.as_ptr();
        let input = unsafe { (*netif).input }.expect("netif_add sets input");
        for pbuf in frames.drain(..) {
            let pbuf = pbuf.into_raw();
            if unsafe { input(pbuf, netif) } != OK {
                unsafe { raw::pbuf_free(pbuf) };
            }
        }
        Ok(())
    }

    pub fn set_link(&self, state: LinkState) {
        let netif = self.netif.as_ptr();
        match state {
            LinkState::Up { .. } => unsafe { raw::netif_set_link_up(netif) },
            LinkState::Down => unsafe { raw::netif_set_link_down(netif) },
        }
    }

    /// tells the driver about every buffer posted or frame sent since the last flush
    pub fn flush(&self) -> StdResult<()> { self.shared.link.borrow_mut().publish() }
}

impl Drop for Interface {
    fn drop(&mut self) {
        let netif = self.netif.as_ptr();
        unsafe {
            raw::dhcp_release_and_stop(netif);
            raw::netif_remove(netif);
            if raw::netif_default.is_null() {
                raw::netif_set_default(raw::netif_list);
            }
            raw::dhcp_cleanup(netif);
            drop(Box::from_raw(netif));
        }
    }
}
