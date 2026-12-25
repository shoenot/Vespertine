mod accounting;
mod transaction;
mod types;
use alloc::collections::BTreeMap;
use alloc::collections::btree_set::BTreeSet;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::fmt::Debug;

pub use accounting::*;
use hal::mmu::pager::{
    PageTable,
    Pager,
    PagerError,
};
use hal::mmu::{
    PageFlags,
    PhysAddr,
    VirtAddr,
};
pub use hal::usercopy::USER_SPACE_LIMIT;
pub use types::*;

use crate::memory::range_tree::{
    RangeEntry,
    RangeMap,
};
use crate::memory::shootdown::shootdown;
use crate::memory::vmm::transaction::{
    AccountingDelta,
    PagerOp,
    VmaTransaction,
};
use crate::memory::vmo::{
    MappingPage,
    PageFill,
    PageLookup,
    PagedBackingStore,
};
use crate::memory::{
    ALLOCATOR,
    FaultError,
    Frame4K,
    PAGER,
    PCAllocator,
    PageSize,
};
use crate::sync::IrqTicketLock;

pub const USER_NULL_GUARD_END: usize = 0x0000_0000_0001_0000; // 64 KiB
pub const USER_IMAGE_BASE: usize = 0x0000_0000_0040_0000; // normal ELF image area
pub const USER_DYNAMIC_BASE: usize = 0x0000_0000_4000_0000; // mmap/reserve search base
pub const USER_INTERPRETER_BASE: usize = 0x0000_0040_0000_0000; // current ld.so base
pub const USER_STACK_TOP: usize = 0x0000_7000_0000_0000;

#[derive(Debug, Clone, Copy)]
struct NormalizedMap {
    start: usize,
    size: usize,
    end: usize,
    backing_offset: usize,
}

#[derive(Debug, Clone, Copy)]
struct NormalizedRange {
    start: usize,
    size: usize,
    end: usize,
}

#[derive(Debug, Clone)]
struct VmaSegment {
    start: usize,
    end: usize,
    vma: Vma,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Vma {
    pub permissions: VmPermissions,
    pub max_permissions: VmPermissions,
    pub cache: CachePolicy,
    pub page_size: PageSize,
    pub backing: VmaBacking,
    pub backing_offset: usize,
    pub accounting: VmaAccounting,
}

impl Vma {
    pub fn new(options: VmOptions, backing: VmaBacking, backing_offset: usize) -> Self {
        Self {
            permissions: options.permissions,
            max_permissions: options.max_permissions,
            cache: options.cache,
            page_size: options.page_size,
            backing,
            backing_offset,
            accounting: VmaAccounting { charge: options.charge },
        }
    }

    fn committed_bytes(&self, size: usize) -> usize {
        match self.backing {
            VmaBacking::Reserved => 0,
            VmaBacking::Vmo(_) => size,
        }
    }
}

struct PagerState {
    pager: Pager,
    owned_pages: BTreeMap<usize, Arc<Frame4K>>,
    shared_pages: BTreeSet<usize>,
}

#[derive(Debug)]
pub struct ManagedUserStack {
    pub base: usize,
    pub len: usize,
    pub backing: Arc<dyn PagedBackingStore>,
}

pub struct VirtMemManager {
    vmas: RangeMap<Vma>,
    pager: IrqTicketLock<PagerState>,
    allocator: &'static PCAllocator,
    accounting: Arc<VmAccounting>,
}

pub enum FaultStep {
    Done,
    Wait(Arc<PageFill>),
}

impl Debug for VirtMemManager {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result { f.debug_struct("VirtMemManager").finish() }
}

impl VirtMemManager {
    pub fn new(allocator: &'static PCAllocator) -> Self { Self::try_new(allocator).expect("cannot allocate address space") }

    pub fn try_new(allocator: &'static PCAllocator) -> Result<Self, VmError> {
        let root_frame = allocator.alloc(super::PageSize::Size4K).ok_or(VmError::OutOfMemory)?;
        unsafe {
            PageTable::from_phys(PhysAddr(root_frame)).zero();
        }

        let mut pager = Pager::new(PhysAddr(root_frame));
        let kernel_root = PAGER.lock().root_phys();
        pager.sync_kernel_mappings(kernel_root);

        Ok(Self {
            vmas: RangeMap::new(),
            pager: IrqTicketLock::new(PagerState { pager, owned_pages: BTreeMap::new(), shared_pages: BTreeSet::new() }),
            allocator,
            accounting: Arc::new(VmAccounting::new()),
        })
    }

    pub fn accounting(&self) -> Arc<VmAccounting> { self.accounting.clone() }

    pub fn find_vma(&self, addr: usize) -> Result<RangeEntry<'_, Vma>, VmError> { self.vmas.get(addr).ok_or(VmError::NotFound) }

    pub fn reserve(&mut self, size: usize, options: VmOptions, backing: VmaBacking) -> Result<usize, VmError> {
        if !options.permissions.allowed_by(options.max_permissions) {
            return Err(VmError::AccessDenied);
        }
        let align = options.page_size.bytes();
        let size = align_up_checked(size, align)?;
        let start = self.vmas.find_gap(size, align, USER_DYNAMIC_BASE, USER_SPACE_LIMIT)?.ok_or(VmError::OutOfMemory)?;

        let vma = Vma::new(options, backing, 0);
        let committed_bytes = vma.committed_bytes(size);

        let mut tx = VmaTransaction::new();
        tx.insert(start, start + size, vma);
        tx.add_reserved(size)?;
        tx.add_committed(committed_bytes)?;

        self.apply_transaction(tx)?;
        Ok(start)
    }

    pub fn map_at(
        &mut self, addr: usize, size: usize, options: VmOptions, backing: VmaBacking, backing_offset: usize, behavior: MapBehavior,
    ) -> Result<usize, VmError> {
        if !options.permissions.allowed_by(options.max_permissions) {
            return Err(VmError::AccessDenied);
        }
        let req = normalize_map_request(addr, size, backing_offset, options.page_size)?;
        let new_vma = Vma::new(options, backing, req.backing_offset);

        match behavior {
            MapBehavior::RequireVacant => {
                if self.vmas.find_overlap(req.start, req.end).is_some() {
                    return Err(VmError::Overlap);
                }

                let committed_bytes = new_vma.committed_bytes(req.size);

                let mut tx = VmaTransaction::new();
                tx.insert(req.start, req.end, new_vma);
                tx.add_reserved(req.size)?;
                tx.add_committed(committed_bytes)?;

                self.apply_transaction(tx)?;
                Ok(req.start)
            },
            MapBehavior::ReplaceContained => {
                let required = required_granularity_for_range(req.start, req.end);

                let mut working = self.vmas.clone();
                let demotion_txs = self.plan_demotions(&mut working, req.start, req.end, required)?;
                let tx = self.build_replace_contained_transaction(req.start, req.end, new_vma, &working)?;
                tx.apply_to_map(&mut working)?;

                if !working.validate() {
                    return Err(VmError::InvalidRange);
                }

                let mut all_txs = Vec::with_capacity(demotion_txs.len() + 1);
                for dtx in &demotion_txs {
                    all_txs.push(dtx);
                }
                all_txs.push(&tx);
                self.execute_pager_ops(&all_txs)?;

                self.vmas = working;
                self.apply_accounting_delta(tx.accounting);

                Ok(req.start)
            },
        }
    }

    pub fn unmap_range(&mut self, addr: usize, size: usize) -> Result<(), VmError> {
        let range = normalize_range(addr, size, PageSize::Size4K)?;
        let required = required_granularity_for_range(range.start, range.end);

        // clone live map, plan and apply demotions sequentially to the clone
        // then collect, build and apply the unmap tx to the clone then
        // ensure integrity and commit to live

        let mut working = self.vmas.clone();
        let demotion_txs = self.plan_demotions(&mut working, range.start, range.end, required)?;
        let segments = collect_overlapping_vmas_from(&working, range.start, range.end);
        require_full_coverage(range.start, range.end, &segments)?;
        let tx = self.build_unmap_transaction(range.start, range.end, &segments)?;
        tx.apply_to_map(&mut working)?;

        if !working.validate() {
            return Err(VmError::InvalidRange);
        }

        let mut all_txs = Vec::with_capacity(demotion_txs.len() + 1);
        for dtx in &demotion_txs {
            all_txs.push(dtx);
        }
        all_txs.push(&tx);
        self.execute_pager_ops(&all_txs)?;

        self.vmas = working;
        self.apply_accounting_delta(tx.accounting);

        Ok(())
    }

    pub fn protect_range(&mut self, addr: usize, size: usize, permissions: VmPermissions) -> Result<(), VmError> {
        let range = normalize_range(addr, size, PageSize::Size4K)?;
        let required = required_granularity_for_range(range.start, range.end);

        let mut working = self.vmas.clone();
        let demotion_txs = self.plan_demotions(&mut working, range.start, range.end, required)?;
        let segments = collect_overlapping_vmas_from(&working, range.start, range.end);
        require_full_coverage(range.start, range.end, &segments)?;
        let tx = self.build_protect_transaction(range.start, range.end, permissions, &segments)?;
        tx.apply_to_map(&mut working)?;

        if !working.validate() {
            return Err(VmError::InvalidRange);
        }

        let mut all_txs = Vec::with_capacity(demotion_txs.len() + 1);
        for dtx in &demotion_txs {
            all_txs.push(dtx);
        }
        all_txs.push(&tx);
        self.execute_pager_ops(&all_txs)?;

        self.vmas = working;
        self.apply_accounting_delta(tx.accounting);

        Ok(())
    }

    fn build_replace_contained_transaction(
        &self, start: usize, end: usize, replacement: Vma, map: &RangeMap<Vma>,
    ) -> Result<VmaTransaction, VmError> {
        let old_entry = map.get(start).ok_or(VmError::NotFound)?;
        let old_start = old_entry.start;
        let old_end = old_entry.end;
        let old = old_entry.value.clone();

        if end > old_end {
            return Err(VmError::NotContained);
        }

        let replaced_size = end - start;
        let old_committed = old.committed_bytes(replaced_size);
        let new_committed = replacement.committed_bytes(replaced_size);

        let mut tx = VmaTransaction::new();
        tx.push_pager_unmap(start, end, old.page_size, old.accounting.charge);
        tx.remove(old_start, old_end);

        if old_start < start {
            let left = old.clone();
            tx.insert(old_start, start, left);
        }

        tx.insert(start, end, replacement);

        if end < old_end {
            let mut right = old;
            right.backing_offset += end - old_start;
            tx.insert(end, old_end, right);
        }

        if new_committed > old_committed {
            tx.add_committed(new_committed - old_committed)?;
        } else {
            tx.sub_committed(old_committed - new_committed)?;
        }

        Ok(tx)
    }

    fn build_unmap_transaction(&self, start: usize, end: usize, segments: &[VmaSegment]) -> Result<VmaTransaction, VmError> {
        let mut tx = VmaTransaction::new();
        for segment in segments {
            let cut_start = segment.start.max(start);
            let cut_end = segment.end.min(end);
            let cut_size = cut_end - cut_start;

            tx.push_pager_unmap(cut_start, cut_end, segment.vma.page_size, segment.vma.accounting.charge);

            tx.remove(segment.start, segment.end);

            if segment.start < cut_start {
                tx.insert(segment.start, cut_start, segment.vma.clone());
            }

            if cut_end < segment.end {
                let right = split_right_vma(&segment.vma, segment.start, cut_end);
                tx.insert(cut_end, segment.end, right);
            }

            tx.sub_reserved(cut_size)?;
            tx.sub_committed(segment.vma.committed_bytes(cut_size))?;
        }
        Ok(tx)
    }

    fn build_protect_transaction(
        &self, start: usize, end: usize, permissions: VmPermissions, segments: &[VmaSegment],
    ) -> Result<VmaTransaction, VmError> {
        let mut tx = VmaTransaction::new();
        for segment in segments {
            let cut_start = segment.start.max(start);
            let cut_end = segment.end.min(end);

            if !permissions.allowed_by(segment.vma.max_permissions) {
                return Err(VmError::AccessDenied);
            }

            if permissions == VmPermissions::GUARD {
                tx.push_pager_unmap(cut_start, cut_end, segment.vma.page_size, segment.vma.accounting.charge);
            } else {
                tx.push_pager_protect(cut_start, cut_end, segment.vma.page_size, permissions);
            }

            tx.remove(segment.start, segment.end);

            if segment.start < cut_start {
                tx.insert(segment.start, cut_start, segment.vma.clone());
            }

            let mut middle = segment.vma.clone();
            middle.permissions = permissions;
            middle.backing_offset += cut_start - segment.start;
            tx.insert(cut_start, cut_end, middle);

            if cut_end < segment.end {
                let right = split_right_vma(&segment.vma, segment.start, cut_end);
                tx.insert(cut_end, segment.end, right);
            }
        }
        Ok(tx)
    }

    fn validate_transaction(&self, tx: &VmaTransaction) -> Result<(), VmError> {
        for remove in &tx.removes {
            let existing = self.vmas.get_by_start(remove.start).ok_or(VmError::NotFound)?;
            if existing.end != remove.end {
                return Err(VmError::InvalidRange);
            }
        }

        for insert in &tx.inserts {
            if insert.start >= insert.end {
                return Err(VmError::InvalidRange);
            }
            if !range_is_aligned_to(insert.start, insert.end, insert.vma.page_size) {
                return Err(VmError::InvalidAlignment);
            }
        }

        let snap = self.accounting.snapshot();
        if tx.accounting.reserved_sub > snap.reserved_bytes + tx.accounting.reserved_add {
            return Err(VmError::Overflow);
        }
        if tx.accounting.committed_sub > snap.committed_bytes + tx.accounting.committed_add {
            return Err(VmError::Overflow);
        }

        Ok(())
    }

    fn apply_transaction(&mut self, tx: VmaTransaction) -> Result<(), VmError> {
        self.validate_transaction(&tx)?;

        // clone the live map and then apply tx to the clone. if the tx fails, the live is untouched.
        // validate the clone before committing it to live.
        let mut next = self.vmas.clone();
        tx.apply_to_map(&mut next)?;
        if !next.validate() {
            return Err(VmError::InvalidRange);
        }

        self.execute_pager_ops(&[&tx])?;

        self.vmas = next;
        self.apply_accounting_delta(tx.accounting);

        Ok(())
    }

    fn build_demote_segment_once_transaction(
        &self, segment: &VmaSegment, target_start: usize, target_end: usize,
    ) -> Result<Option<VmaTransaction>, VmError> {
        let Some(next_page_size) = segment.vma.page_size.demoted() else {
            return Ok(None);
        };

        let old_align = segment.vma.page_size.bytes();
        let demote_start = align_down(target_start, old_align).max(segment.start);
        let demote_end = align_up_checked(target_end, old_align)?.min(segment.end);

        if demote_start >= demote_end {
            return Ok(None);
        }

        let mut tx = VmaTransaction::new();
        tx.push_pager_demote(demote_start, demote_end, segment.vma.page_size);
        tx.remove(segment.start, segment.end);

        if segment.start < demote_start {
            tx.insert(segment.start, demote_start, segment.vma.clone());
        }

        let mut demoted = segment.vma.clone();
        demoted.page_size = next_page_size;
        demoted.backing_offset += demote_start - segment.start;
        tx.insert(demote_start, demote_end, demoted);

        if demote_end < segment.end {
            let right = split_right_vma(&segment.vma, segment.start, demote_end);
            tx.insert(demote_end, segment.end, right);
        }

        Ok(Some(tx))
    }

    fn plan_demotions(
        &self, working: &mut RangeMap<Vma>, start: usize, end: usize, required: PageSize,
    ) -> Result<Vec<VmaTransaction>, VmError> {
        let mut txs = Vec::new();

        loop {
            let segments = collect_overlapping_vmas_from(working, start, end);
            require_full_coverage(start, end, &segments)?;

            let mut changed = false;

            for segment in &segments {
                if segment.vma.page_size > required {
                    let Some(tx) = self.build_demote_segment_once_transaction(segment, start, end)? else {
                        continue;
                    };

                    tx.apply_to_map(working)?;
                    txs.push(tx);
                    changed = true;
                    break;
                }
            }

            if !changed {
                return Ok(txs);
            }
        }
    }

    pub fn handle_page_fault(&self, addr: usize, error_code: usize) -> Result<(), FaultError> {
        match self.fault(addr, error_code & 0x2 != 0, error_code & 0x10 != 0, error_code & 0x4 != 0)? {
            FaultStep::Done => Ok(()),
            FaultStep::Wait(_) => Err(FaultError::WouldBlock),
        }
    }

    /// resolve a fault without sleeping
    pub fn fault(&self, addr: usize, write: bool, fetch: bool, user: bool) -> Result<FaultStep, FaultError> {
        let vma_entry = self.find_vma(addr).map_err(|_| FaultError::InvalidAddress)?;
        let vma = &vma_entry.value;

        if write && !vma.permissions.contains(VmPermissions::WRITE) {
            return Err(FaultError::AccessDenied);
        }
        if fetch && !vma.permissions.contains(VmPermissions::EXECUTE) {
            return Err(FaultError::AccessDenied);
        }
        if user && !vma.permissions.contains(VmPermissions::USER) {
            return Err(FaultError::AccessDenied);
        }
        if vma.permissions.contains(VmPermissions::GUARD) {
            return Err(FaultError::AccessDenied);
        }

        let size = PageSize::Size4K;
        if vma.page_size != size {
            return Err(FaultError::InvalidAddress);
        }
        let VmaBacking::Vmo(vmo) = &vma.backing else { return Err(FaultError::AccessDenied) };

        let virt = VirtAddr(addr & !0xFFF);
        let backing_offset = vma.backing_offset.checked_add(virt.0 - vma_entry.start).ok_or(FaultError::InvalidAddress)?;

        // a present page only faults for copy-on-write. anything else either lost a race or is denied
        {
            let state = self.pager.lock();
            if let Some((_, _, flags)) = state.pager.translate(virt) {
                if !(write && state.shared_pages.contains(&virt.0)) {
                    let denied = (write && !flags.contains(PageFlags::WRITABLE)) || (fetch && flags.contains(PageFlags::NO_EXECUTE));
                    return if denied { Err(FaultError::AccessDenied) } else { Ok(FaultStep::Done) };
                }
            }
        }

        let page = match vmo.page_for_fault(backing_offset, write).map_err(|_| FaultError::OutOfMemory)? {
            PageLookup::Ready(page) => page,
            PageLookup::Fill(fill) => return Ok(FaultStep::Wait(fill)),
        };

        let (phys, cache, shared) = match &page {
            MappingPage::Owned(frame) => (PhysAddr(frame.phys()), PageFlags(0), false),
            MappingPage::Shared(frame) => (PhysAddr(frame.phys()), PageFlags(0), true),
            MappingPage::Device { phys, cache } => (*phys, *cache, false),
        };
        let mut flags = vma.permissions.to_hardware_flags() | PageFlags::PRESENT | cache;
        if shared {
            flags = flags.remove(PageFlags::WRITABLE);
        }

        let mut state = self.pager.lock();
        let PagerState { pager, owned_pages, shared_pages } = &mut *state;
        let mut allocator = PCAllocator {};

        if let Some((installed_phys, installed_size, installed_flags)) = pager.translate(virt) {
            // copy-on-write: swap the shared cache frame for the private copy
            if shared_pages.contains(&virt.0) && !shared {
                let MappingPage::Owned(frame) = page else { return Err(FaultError::InvalidAddress) };
                pager.unmap_page_no_flush(virt, size).map_err(|_| FaultError::InvalidAddress)?;
                shared_pages.remove(&virt.0);
                let mapped = pager.map_page(virt, phys, flags, size, &mut allocator);
                let retired = match mapped {
                    Ok(()) => owned_pages.insert(virt.0, frame),
                    Err(_) => owned_pages.remove(&virt.0),
                };
                drop(state);
                // other cores may still translate to the shared frame
                shootdown(virt.0, size.bytes());
                drop(retired);
                return match mapped {
                    Ok(()) => Ok(FaultStep::Done),
                    Err(error) => {
                        self.accounting.sub_resident(size.bytes(), vma.accounting.charge);
                        Err(if error == PagerError::OutOfMemory { FaultError::OutOfMemory } else { FaultError::InvalidAddress })
                    },
                };
            }

            let mapping_mask = PageFlags::WRITABLE |
                PageFlags::USER_ACCESSIBLE |
                PageFlags::NO_EXECUTE |
                PageFlags::WRITE_THROUGH |
                PageFlags::NO_CACHE |
                PageFlags::PAT_4K;
            if installed_phys != phys || installed_size != size || (installed_flags & mapping_mask) != (flags & mapping_mask) {
                // a private copy beat this shared lookup: let the access retry against it
                return if shared { Ok(FaultStep::Done) } else { Err(FaultError::AccessDenied) };
            }
            return match (&page, owned_pages.get(&virt.0)) {
                (MappingPage::Owned(frame) | MappingPage::Shared(frame), Some(installed)) if Arc::ptr_eq(frame, installed) => {
                    Ok(FaultStep::Done)
                },
                (MappingPage::Device { .. }, None) => Ok(FaultStep::Done),
                _ => Err(FaultError::InvalidAddress),
            };
        }

        if owned_pages.contains_key(&virt.0) {
            return Err(FaultError::InvalidAddress);
        }
        if let MappingPage::Owned(frame) | MappingPage::Shared(frame) = page {
            owned_pages.insert(virt.0, frame);
        }

        match pager.map_page(virt, phys, flags, size, &mut allocator) {
            Ok(()) => {
                if shared {
                    shared_pages.insert(virt.0);
                }
                self.accounting.add_resident(size.bytes(), vma.accounting.charge);
                Ok(FaultStep::Done)
            },
            Err(error) => {
                owned_pages.remove(&virt.0);
                Err(if error == PagerError::OutOfMemory { FaultError::OutOfMemory } else { FaultError::InvalidAddress })
            },
        }
    }

    fn execute_pager_ops(&mut self, txs: &[&VmaTransaction]) -> Result<(), VmError> {
        let ops = || txs.iter().flat_map(|&tx| tx.pager_ops.iter());
        if ops().next().is_none() {
            return Ok(());
        }

        let mut state = self.pager.lock();
        let PagerState { pager, owned_pages, shared_pages } = &mut *state;
        let mut alloc_wrapper = PCAllocator {};

        let base_page_batch = ops().all(|op| {
            matches!(op, PagerOp::Unmap { page_size: PageSize::Size4K, .. } | PagerOp::Protect { page_size: PageSize::Size4K, .. })
        });

        if base_page_batch {
            for op in ops() {
                let (start, end) = match *op {
                    PagerOp::Unmap { start, end, .. } | PagerOp::Protect { start, end, .. } => (start, end),
                    _ => unreachable!("non-base operation in a base-page batch"),
                };

                if start >= end ||
                    start < USER_NULL_GUARD_END ||
                    end > USER_SPACE_LIMIT ||
                    !range_is_aligned_to(start, end, PageSize::Size4K)
                {
                    return Err(VmError::InvalidRange);
                }

                for va in (start..end).step_by(PageSize::Size4K.bytes()) {
                    match pager.translate(VirtAddr(va)) {
                        Some((phys, PageSize::Size4K, _)) => {
                            if let Some(frame) = owned_pages.get(&va) {
                                if frame.phys() != phys.0 {
                                    return Err(VmError::MappingFailed);
                                };
                            }
                        },
                        Some(_) => return Err(VmError::MappingFailed),
                        None if owned_pages.contains_key(&va) => return Err(VmError::MappingFailed),
                        None => {},
                    }
                }
            }
        }

        let mut retire_capacity = 0usize;
        for op in ops() {
            if let PagerOp::Unmap { start, end, page_size: PageSize::Size4K, .. } = *op {
                retire_capacity = retire_capacity.checked_add(owned_pages.range(start..end).count()).ok_or(VmError::Overflow)?;
            }
        }

        let mut retired = Vec::new();
        retired.try_reserve_exact(retire_capacity).map_err(|_| VmError::OutOfMemory)?;

        let mut min_start = usize::MAX;
        let mut max_end = 0;

        let result = (|| -> Result<(), VmError> {
            for op in ops() {
                let (start, end) = match *op {
                    PagerOp::Unmap { start, end, .. } |
                    PagerOp::Protect { start, end, .. } |
                    PagerOp::Demote { start, end, .. } |
                    PagerOp::Map { start, end, .. } => (start, end),
                };
                min_start = min_start.min(start);
                max_end = max_end.max(end);

                match op {
                    PagerOp::Unmap { start, end, page_size, charge } => {
                        let mut current = *start;
                        while current < *end {
                            match pager.unmap_page_no_flush(VirtAddr(current), *page_size) {
                                Ok(_) => {
                                    if *page_size == PageSize::Size4K {
                                        if let Some(frame) = owned_pages.remove(&current) {
                                            retired.push(frame)
                                        };
                                        shared_pages.remove(&current);
                                    }
                                    self.accounting.sub_resident(page_size.bytes(), *charge);
                                },
                                Err(e) if e != hal::mmu::pager::PagerError::NotMapped => return Err(VmError::MappingFailed),
                                _ => {},
                            }
                            current += page_size.bytes();
                        }
                    },
                    PagerOp::Protect { start, end, page_size, permissions } => {
                        let mut current = *start;
                        let mut hw_flags = permissions.to_hardware_flags();
                        hw_flags = hw_flags.insert(PageFlags::PRESENT);
                        while current < *end {
                            // a shared cache frame stays read-only whatever the VMA allows, writes go through COW
                            let flags = if *page_size == PageSize::Size4K && shared_pages.contains(&current) {
                                hw_flags.remove(PageFlags::WRITABLE)
                            } else {
                                hw_flags
                            };
                            if let Err(e) = pager.change_flags_no_flush(VirtAddr(current), flags, *page_size) {
                                if e != hal::mmu::pager::PagerError::NotMapped {
                                    return Err(VmError::MappingFailed);
                                }
                            }
                            current += page_size.bytes();
                        }
                    },
                    PagerOp::Demote { start, end, from } => {
                        let mut current = *start;
                        while current < *end {
                            if let Err(e) = pager.demote_page_no_flush(VirtAddr(current), *from, &mut alloc_wrapper) {
                                if e != hal::mmu::pager::PagerError::NotMapped {
                                    return Err(VmError::MappingFailed);
                                }
                            }
                            current += from.bytes();
                        }
                    },
                    PagerOp::Map { start, end, phys, page_size, permissions } => {
                        let mut current_virt = *start;
                        let mut current_phys = *phys;
                        let mut hw_flags = permissions.to_hardware_flags();
                        hw_flags = hw_flags.insert(PageFlags::PRESENT);
                        while current_virt < *end {
                            if let Err(e) = pager.map_page(
                                VirtAddr(current_virt),
                                hal::mmu::PhysAddr(current_phys),
                                hw_flags,
                                *page_size,
                                &mut alloc_wrapper,
                            ) {
                                if e != hal::mmu::pager::PagerError::AlreadyMapped {
                                    return Err(VmError::MappingFailed);
                                }
                            }
                            current_virt += page_size.bytes();
                            current_phys += page_size.bytes();
                        }
                    },
                }
            }
            Ok(())
        })();

        drop(state);
        if max_end > min_start {
            shootdown(min_start, max_end - min_start);
        }
        drop(retired);
        result
    }

    fn apply_accounting_delta(&self, accounting: AccountingDelta) {
        self.accounting.add_reserved(accounting.reserved_add);
        self.accounting.sub_reserved(accounting.reserved_sub);
        self.accounting.add_committed(accounting.committed_add);
        self.accounting.sub_committed(accounting.committed_sub);
    }

    pub fn address_space_root(&self) -> usize { self.pager.lock().pager.root_phys().0 }

    pub fn refresh_kernel_mappings(&self, kernel_root: usize) { self.pager.lock().pager.sync_kernel_mappings(PhysAddr(kernel_root)); }

    pub fn validate(&self) -> bool { self.vmas.validate() }

    pub fn reserve_thread_stack(&mut self, usable: usize, align: usize, backing: Arc<dyn PagedBackingStore>) -> Result<ManagedUserStack, VmError> {
        let page = PageSize::Size4K.bytes();
        let len = usable.checked_add(page).ok_or(VmError::Overflow)?;
        let base = self.vmas.find_gap(len, align, USER_DYNAMIC_BASE, USER_SPACE_LIMIT)?.ok_or(VmError::OutOfMemory)?;
        let inner = base + page;

        let mut tx = VmaTransaction::new();
        tx.insert(base, inner, Vma::new(VmOptions::guard(), VmaBacking::Vmo(Arc::clone(&backing)), 0));
        tx.insert(inner, base + len, Vma::new(VmOptions::user_rw(), VmaBacking::Vmo(Arc::clone(&backing)), page));
        tx.add_reserved(len)?;
        tx.add_committed(len)?;
        self.apply_transaction(tx)?;

        Ok(ManagedUserStack { base, len, backing })
    }

    pub fn rollback_fresh_stack(&mut self, stack: &ManagedUserStack) {
        let usable_start = stack.base + PageSize::Size4K.bytes();
        let end = stack.base + stack.len;
        let spans = [(stack.base, usable_start), (usable_start, end)];

        for (start, stop) in spans {
            let entry = self.vmas.get_by_start(start).expect("fresh stack VMA missing");
            assert_eq!(entry.end, stop);
            assert!(matches!(&entry.value.backing, VmaBacking::Vmo(backing) if Arc::ptr_eq(backing, &stack.backing)));
        }

        for (start, stop) in spans {
            self.vmas.remove_exact(start, stop).expect("fresh stack VMA changed");
        }

        self.accounting.sub_reserved(stack.len);
        self.accounting.sub_committed(stack.len);
    }

    pub fn release_managed_stack(&mut self, stack: &ManagedUserStack) -> Result<(), VmError> {
        let end = stack.base + stack.len;
        for segment in collect_overlapping_vmas_from(&self.vmas, stack.base, end) {
            let VmaBacking::Vmo(backing) = &segment.vma.backing else { continue };
            if Arc::ptr_eq(backing, &stack.backing) {
                let start = segment.start.max(stack.base);
                let stop = segment.end.min(end);
                self.unmap_range(start, stop - start)?;
            }
        }
        Ok(())
    }
}

impl Drop for VirtMemManager {
    fn drop(&mut self) {
        let mut state = self.pager.lock();
        let mut alloc_wrapper = PCAllocator {};

        state.pager.free_user_page_tables(&mut alloc_wrapper);

        let root_phys = state.pager.root_phys().0;
        ALLOCATOR.free(root_phys, PageSize::Size4K);
    }
}

fn collect_overlapping_vmas_from(map: &RangeMap<Vma>, start: usize, end: usize) -> Vec<VmaSegment> {
    let mut segments = Vec::new();
    map.for_each(|vma| {
        if vma.end <= start || vma.start >= end {
            return;
        }
        segments.push(VmaSegment { start: vma.start, end: vma.end, vma: vma.value.clone() });
    });
    segments
}

fn require_full_coverage(start: usize, end: usize, segments: &[VmaSegment]) -> Result<(), VmError> {
    let mut cursor = start;
    for segment in segments {
        if segment.start > cursor {
            return Err(VmError::NotFound);
        }
        if segment.end > cursor {
            cursor = segment.end;
        }
        if cursor >= end {
            return Ok(());
        }
    }
    Err(VmError::NotFound)
}

fn align_down(addr: usize, align: usize) -> usize { addr & !(align - 1) }

fn align_up_checked(value: usize, align: usize) -> Result<usize, VmError> {
    if align == 0 || !align.is_power_of_two() {
        return Err(VmError::InvalidArgument);
    }
    value.checked_add(align - 1).map(|v| v & !(align - 1)).ok_or(VmError::Overflow)
}

fn is_aligned_to(addr: usize, page_size: PageSize) -> bool { addr & (page_size.bytes() - 1) == 0 }

fn range_is_aligned_to(start: usize, end: usize, page_size: PageSize) -> bool {
    is_aligned_to(start, page_size) && is_aligned_to(end, page_size)
}

fn split_right_vma(old: &Vma, old_start: usize, new_start: usize) -> Vma {
    let mut right = old.clone();
    right.backing_offset += new_start - old_start;
    right
}

fn required_granularity_for_range(start: usize, end: usize) -> PageSize {
    if range_is_aligned_to(start, end, PageSize::Size1G) {
        PageSize::Size1G
    } else if range_is_aligned_to(start, end, PageSize::Size2M) {
        PageSize::Size2M
    } else {
        PageSize::Size4K
    }
}

fn normalize_map_request(addr: usize, size: usize, backing_offset: usize, page_size: PageSize) -> Result<NormalizedMap, VmError> {
    if size == 0 {
        return Err(VmError::InvalidRange);
    }
    let align = page_size.bytes();

    if addr & (align - 1) != 0 {
        return Err(VmError::InvalidArgument);
    }
    if backing_offset & (align - 1) != 0 {
        return Err(VmError::InvalidArgument);
    }

    let page_offset = addr & (align - 1);
    let start = align_down(addr, align);
    if start < USER_NULL_GUARD_END {
        return Err(VmError::InvalidRange);
    }

    let size_with_offset = size.checked_add(page_offset).ok_or(VmError::Overflow)?;
    let size = align_up_checked(size_with_offset, align)?;
    let end = start.checked_add(size).ok_or(VmError::Overflow)?;

    if end > USER_SPACE_LIMIT {
        return Err(VmError::InvalidRange);
    }

    let backing_offset = backing_offset.checked_sub(page_offset).ok_or(VmError::InvalidArgument)?;

    Ok(NormalizedMap { start, size, end, backing_offset })
}

fn normalize_range(addr: usize, size: usize, page_size: PageSize) -> Result<NormalizedRange, VmError> {
    if size == 0 {
        return Err(VmError::InvalidRange);
    }
    let align = page_size.bytes();
    let page_offset = addr & (align - 1);
    let start = align_down(addr, align);
    if start < USER_NULL_GUARD_END {
        return Err(VmError::InvalidRange);
    }

    let size_with_offset = size.checked_add(page_offset).ok_or(VmError::Overflow)?;
    let size = align_up_checked(size_with_offset, align)?;
    let end = start.checked_add(size).ok_or(VmError::Overflow)?;

    if end > USER_SPACE_LIMIT {
        return Err(VmError::InvalidRange);
    }

    Ok(NormalizedRange { start, size, end })
}
