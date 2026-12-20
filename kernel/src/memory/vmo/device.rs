use core::any::Any;
use core::fmt::Debug;

use core::ops::Range;
use alloc::sync::Arc;

use alloc::vec::Vec;
use hal::boot::BootMemoryKind;
use hal::mmu::{
    PageFlags,
    PageSize,
    PhysAddr,
    VirtAddr,
};

use crate::memory::vmo::{
    MappingPage,
    PagedBackingStore,
};
use crate::memory::{
    PAGE_SIZE_4K,
    PAGER,
};

pub struct DeviceVmo {
    base: PhysAddr,
    len: usize,
    mapped_len: usize,
    cache: PageFlags,
    holes: Vec<Range<usize>>,
    _owner: Option<Arc<dyn Any + Send + Sync>>,
}

impl Debug for DeviceVmo {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "base: {}, len: {}, cache: {}", self.base.0, self.len, self.cache.0)
    }
}

fn cache_for_4k(size: PageSize, flags: PageFlags) -> PageFlags {
    let mut cache = flags & (PageFlags::WRITE_THROUGH | PageFlags::NO_CACHE);
    let pat = if size == PageSize::Size4K { PageFlags::PAT_4K } else { PageFlags::PAT_LARGE };

    if flags.contains(pat) {
        cache = cache | PageFlags::PAT_4K;
    }

    cache
}

impl DeviceVmo {
    pub fn from_kernel_mapping(virt: usize, len: usize) -> Option<Arc<Self>> {
        if virt % PAGE_SIZE_4K != 0 || len == 0 {
            return None;
        };

        let mapped_len = len.div_ceil(PAGE_SIZE_4K).checked_mul(PAGE_SIZE_4K)?;
        let pager = PAGER.lock();

        let (base, size, flags) = pager.translate(VirtAddr(virt))?;
        let cache = cache_for_4k(size, flags);
        base.0.checked_add(mapped_len)?;

        for offset in (0..mapped_len).step_by(PAGE_SIZE_4K) {
            let addr = VirtAddr(virt.checked_add(offset)?);
            let (phys, size, flags) = pager.translate(addr)?;
            if phys.0 != base.0 + offset || cache_for_4k(size, flags) != cache {
                return None;
            }
        }

        Some(Arc::new(Self { base, len, mapped_len, cache, holes: Vec::new(), _owner: None }))
    }

    pub fn for_bar(
        base: PhysAddr,
        len: usize,
        cache: PageFlags,
        holes: Vec<Range<usize>>,
        owner: Arc<dyn Any + Send + Sync>,
    ) -> Option<Arc<Self>> {
        if base.0 % PAGE_SIZE_4K != 0 || len == 0 { return None };
        let mapped_len = len.checked_next_multiple_of(PAGE_SIZE_4K)?;
        let end = base.0.checked_add(mapped_len)? as usize;

        let mut overlaps_ram = false;
        hal::boot::for_each_memory_region(|region| {
            let region_end = region.base + region.length;
            if region.kind != BootMemoryKind::Reserved && (region.base as usize) < end && base.0 < region_end as usize {
                overlaps_ram = true;
            }
        });
        if overlaps_ram {
            return None;
        }
        Some(Arc::new(Self { base, len, mapped_len, cache, holes, _owner: Some(owner) }))
    }
}



impl PagedBackingStore for DeviceVmo {
    fn page_for_mapping(&self, offset: usize) -> Result<MappingPage, ()> {
        if offset % PAGE_SIZE_4K != 0 || offset >= self.mapped_len || self.holes.iter().any(|h| h.contains(&offset)) {
            return Err(());
        };
        Ok(MappingPage::Device { phys: PhysAddr(self.base.0 + offset), cache: self.cache })
    }

    fn device_mapping_len(&self) -> Option<usize> { Some(self.mapped_len) }
}
