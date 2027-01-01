use alloc::boxed::Box;
use alloc::sync::Arc;
use alloc::vec::Vec;

use async_trait::async_trait;
use vespertine_abi::{
    DmaSegment,
    Invocation,
};

use crate::memory::vmo::PagedBackingStore;
use crate::memory::{
    Frame4K,
    PAGE_SIZE_4K,
};
use crate::object::device::{
    DeviceState,
    bytes_of,
};
use crate::object::invoke::{
    InvocationError,
    InvokeContext,
};
use crate::object::{
    HandleAuthority,
    InvocationResult,
    KernelObject,
};

#[derive(Debug)]
pub struct DmaPins {
    _frames: Vec<Arc<Frame4K>>,
    _vmo: Option<Arc<dyn PagedBackingStore>>,
}

impl DmaPins {
    pub(crate) fn from_frames(frames: Vec<Arc<Frame4K>>) -> Self { Self { _frames: frames, _vmo: None } }
}

#[derive(Debug)]
pub(crate) struct DmaMapping {
    device: Arc<DeviceState>,
    segments: Vec<DmaSegment>,
    pins: Option<DmaPins>,
}

impl DmaMapping {
    pub(crate) fn new(device: &Arc<DeviceState>, vmo: Arc<dyn PagedBackingStore>, offset: usize, len: usize) -> InvocationResult<Self> {
        let anonymous = vmo.as_anonymous().ok_or(InvocationError::InvalidArgument)?;
        let end = offset.checked_add(len).filter(|&end| len != 0 && end <= anonymous.len()).ok_or(InvocationError::InvalidArgument)?;
        if offset % PAGE_SIZE_4K != 0 {
            return Err(InvocationError::InvalidArgument);
        }

        let mut frames = Vec::new();
        let mut segments: Vec<DmaSegment> = Vec::new();
        for page in (offset..end).step_by(PAGE_SIZE_4K) {
            let frame = anonymous.get_page(page).map_err(|()| InvocationError::OutOfMemory)?;
            let address = frame.phys() as u64;
            let bytes = (end - page).min(PAGE_SIZE_4K) as u64;
            match segments.last_mut() {
                Some(last) if last.address + last.len == address => last.len += bytes,
                _ => segments.push(DmaSegment { address, len: bytes }),
            }
            frames.push(frame);
        }
        Ok(Self { device: Arc::clone(device), segments, pins: Some(DmaPins { _frames: frames, _vmo: Some(vmo) }) })
    }
}

#[async_trait]
impl KernelObject for DmaMapping {
    fn type_name(&self) -> &'static str { "DmaMapping" }

    async fn invoke(&self, invocation: Invocation, _authority: HandleAuthority, ctx: InvokeContext<'_>) -> InvocationResult<usize> {
        const SEGMENT: usize = size_of::<DmaSegment>();
        match invocation {
            Invocation::Read { offset, buffer_ptr, len } => {
                if offset == usize::MAX || offset % SEGMENT != 0 || len % SEGMENT != 0 {
                    return Err(InvocationError::InvalidArgument);
                }
                let mut written = 0;
                for segment in self.segments.iter().skip(offset / SEGMENT).take(len / SEGMENT) {
                    unsafe { ctx.write_buffer(buffer_ptr + written, bytes_of(segment))? };
                    written += SEGMENT;
                }
                Ok(written)
            },
            _ => Err(InvocationError::UnsupportedOperation),
        }
    }
}

impl Drop for DmaMapping {
    fn drop(&mut self) {
        if let Some(pins) = self.pins.take() {
            self.device.release_pins(pins);
        }
    }
}
