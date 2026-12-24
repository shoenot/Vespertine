use core::mem::ManuallyDrop;
use core::ptr::NonNull;

use super::{
    OK,
    raw,
};

/// one reference to a pbuf, given back to lwIP on drop
pub struct Pbuf(NonNull<raw::pbuf>);

impl Pbuf {
    /// a copy of 'bytes' in pool pbufs, chained if it doesn't fit one. None when the pool is empty
    pub fn copy_of(bytes: &[u8]) -> Option<Self> {
        let len = u16::try_from(bytes.len()).ok()?;

        let pbuf = NonNull::new(unsafe { raw::pbuf_alloc(raw::PBUF_RAW, len, raw::PBUF_POOL) })?;

        let taken = unsafe { raw::pbuf_take(pbuf.as_ptr(), bytes.as_ptr().cast(), len) };

        assert_eq!(taken, OK, "a pbuf allocated for {len} bytes holds {len} bytes");
        Some(Self(pbuf))
    }

    /// hands this reference to lwIP
    pub fn into_raw(self) -> *mut raw::pbuf { ManuallyDrop::new(self).0.as_ptr() }

    /// takes over a reference that lwIP handed out
    pub unsafe fn from_raw(pbuf: NonNull<raw::pbuf>) -> Self { Self(pbuf) }

    /// bytes in the whole chain
    pub fn len(&self) -> usize { usize::from(unsafe { self.0.as_ref() }.tot_len) }

    /// copies from 'offset' onwards into 'buf', returning how many bytes that was
    pub fn copy_to(&self, offset: usize, buf: &mut [u8]) -> usize {
        let len = buf.len().min(self.len() - offset);
        // SAFETY: both fit bc a pbuf chain is at most u16::MAX bytes
        usize::from(unsafe { raw::pbuf_copy_partial(self.0.as_ptr(), buf.as_mut_ptr().cast(), len as u16, offset as u16) })
    }
}

impl Drop for Pbuf {
    fn drop(&mut self) { unsafe { raw::pbuf_free(self.0.as_ptr()) }; }
}
