use alloc::sync::Arc;
use core::ptr::copy_nonoverlapping;

use super::{
    Elf64_Ehdr,
    LoaderError,
    P_Type,
};
use crate::memory::PAGE_SIZE_4K as PAGE;
use crate::memory::pool::PoolState;
use crate::memory::vmm::{
    ManagedUserStack,
    USER_SPACE_LIMIT,
    VirtMemManager,
};
use crate::memory::vmo::AnonymousVmo;
use crate::object::KObj;
use crate::object::invoke::InvocationError;

#[derive(Debug)]
pub struct StaticTls {
    template: Option<Arc<AnonymousVmo>>,
    skip: usize,
    initialized: usize,
    distance: usize,
    align: usize,
}

impl StaticTls {
    pub async fn load(file: &KObj, header: &Elf64_Ehdr, bytes: &[u8], pool: &Arc<PoolState>) -> Result<Option<Arc<Self>>, LoaderError> {
        let mut headers = header.prog_headers(bytes).ok_or(LoaderError::InvalidBuffer)?.filter(|h| {
            h.p_type == P_Type::PT_TLS as u32
        });
        let Some(h) = headers.next() else { return Ok(None) };
        let align = (h.p_align as usize).max(1);
        let initialized = h.p_filesz as usize;
        let size = h.p_memsz as usize;
        let offset = h.p_offset as usize;
        let addr = h.p_vaddr as usize;
        if headers.next().is_some() ||
            initialized > size ||
            !align.is_power_of_two() ||
            align >= USER_SPACE_LIMIT ||
            addr % align != offset % align ||
            addr.checked_add(size).is_none_or(|end| end > USER_SPACE_LIMIT) ||
            offset.checked_add(initialized).is_none() {
            return Err(LoaderError::InvalidBuffer);
        }
        if size == 0 { return Ok(None) };
        // LLD x86-64 TPOFF is relative to a TP aligned to p_align
        let padding = (addr + size).wrapping_neg() & (align - 1);
        let distance = size.checked_add(padding).ok_or(LoaderError::InvalidBuffer)?;
        let skip = offset % PAGE;
        let template = if initialized == 0 {
            None
        } else {
            let contained = header.prog_headers(bytes).ok_or(LoaderError::InvalidBuffer)?.any(|p| {
                p.p_type == P_Type::PT_LOAD as u32 
                    && offset
                        .checked_sub(p.p_offset as usize)
                        .is_some_and(|d| addr.checked_sub(p.p_vaddr as usize) == Some(d) && d + initialized <= p.p_filesz as usize)
            });
            if !contained {
                return Err(LoaderError::InvalidBuffer);
            }
            let len = skip + initialized;
            let pages = AnonymousVmo::new_in_pool(len.next_multiple_of(PAGE), pool)?;
            file.copy_file_into_vmo(offset - skip, len, &pages).await?;
            Some(pages)
        };
        Ok(Some(Arc::new(Self { template, skip, initialized, distance, align: align.max(16) })))
    }
}

pub struct PreparedStack {
    pub vmo: Arc<AnonymousVmo>,
    pub stack_end: usize,
    tp: Option<(usize, Arc<crate::memory::Frame4K>)>,
    align: usize,
}

impl PreparedStack {
    pub fn new(usable: usize, tls: Option<&StaticTls>, pool: &Arc<PoolState>, initial: bool) -> Result<Self, InvocationError> {
        // Offsets include the low guard. Stack payload ends before TLS begins
        let stack_end = usable.checked_add(PAGE).ok_or(InvocationError::InvalidArgument)?;
        let (len, tp, align) = if let Some(t) = tls {
            let tp = stack_end
                .checked_add(t.distance)
                .and_then(|n| n.checked_next_multiple_of(t.align))
                .ok_or(InvocationError::InvalidArgument)?;
            let len = tp
                .checked_add(size_of::<usize>())
                .and_then(|n| n.checked_next_multiple_of(PAGE))
                .ok_or(InvocationError::InvalidArgument)?;
            (len, Some(tp), t.align.max(PAGE))
        } else {
            (stack_end, None, PAGE)
        };
        if len >= USER_SPACE_LIMIT {
            return Err(InvocationError::InvalidArgument);
        }
        let vmo = if initial { AnonymousVmo::new_charged_on_touch(len, pool) } else { AnonymousVmo::new_in_pool(len, pool)? };
        if let (Some(t), Some(tp)) = (tls, tp) && let Some(src) = &t.template {
            let mut done = 0;
            while done < t.initialized {
                let a = t.skip + done;
                let b = tp - t.distance + done;
                let n = (t.initialized - done).min(PAGE - a % PAGE).min(PAGE - b % PAGE);
                let from = src.get_page(a).map_err(|_| InvocationError::OutOfMemory)?;
                let to = vmo.get_page(b).map_err(|_| InvocationError::OutOfMemory)?;
                unsafe { copy_nonoverlapping((from.virt() + a % PAGE) as *const u8, (to.virt() + b % PAGE) as *mut u8, n) };
                done += n;
            }
        }
        // prefault the self pointer before acquiring the address-space lock
        let tp = match tp {
            None => None,
            Some(off) => Some((off, vmo.get_page(off).map_err(|_| InvocationError::OutOfMemory)?)),
        };
        Ok(Self { vmo, stack_end, tp, align })
    }

    pub fn reserve(&mut self, vmm: &mut VirtMemManager) -> Result<(ManagedUserStack, usize), InvocationError> {
        let stack = vmm.reserve_thread_stack(self.vmo.len() - PAGE, self.align, self.vmo.clone())?;
        let fs = if let Some((off, frame)) = self.tp.take() {
            let tp = stack.base + off;
            unsafe { ((frame.virt() + off % PAGE) as *mut usize).write(tp) };
            tp
        } else {
            0
        };
        Ok((stack, fs))
    }
}
