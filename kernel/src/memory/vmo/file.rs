use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::sync::{
    Arc,
    Weak,
};
use alloc::vec::Vec;
use core::future::poll_fn;
use core::sync::atomic::{
    AtomicUsize,
    Ordering,
};
use core::task::Poll;

use crate::executor::Executor;
use crate::executor::async_mutex::AsyncMutex;
use crate::executor::syscall_bridge::block_on;
use crate::executor::waiter::{
    AsyncWaiter,
    WaiterList,
    wake_all,
};
use crate::memory::vmo::{
    MappingPage,
    PagedBackingStore,
};
use crate::memory::{
    Frame4K,
    PAGE_SIZE_4K,
};
use crate::object::invoke::InvocationError;
use crate::storage::fs::{
    VfsNode,
    VfsReadError,
};
use crate::sync::IrqTicketLock;

static CACHES: IrqTicketLock<Vec<Weak<FileVmo>>> = IrqTicketLock::new(Vec::new());

static RECLAIM_CURSOR: AtomicUsize = AtomicUsize::new(0);

#[derive(Debug, Clone, Copy)]
pub enum FilePageWriteback {
    Page,
    TailBlock { offset: usize },
}

#[derive(Debug)]
struct FillState {
    result: Option<Result<(), VfsReadError>>,
    waiters: WaiterList,
}

#[derive(Debug)]
pub struct PageFill {
    state: IrqTicketLock<FillState>,
}

impl PageFill {
    fn new() -> Self { Self { state: IrqTicketLock::new(FillState { result: None, waiters: WaiterList::new() }) } }

    pub async fn wait(&self) -> Result<(), InvocationError> {
        let mut waiter = None;

        poll_fn(|cx| {
            let mut state = self.state.lock();
            if let Some(result) = state.result {
                return Poll::Ready(result.map_err(InvocationError::from));
            }

            let waiter = waiter.get_or_insert_with(AsyncWaiter::new);
            state.waiters.register(waiter, cx.waker());
            Poll::Pending
        })
        .await
    }

    fn finish(&self, result: Result<(), VfsReadError>) {
        let wakers = {
            let mut state = self.state.lock();
            debug_assert!(state.result.is_none());
            state.result = Some(result);
            state.waiters.take_wakers()
        };

        wake_all(wakers);
    }
}

#[derive(Debug)]
struct CachedPage {
    frame: Arc<Frame4K>,
    writeback: Option<FilePageWriteback>,
    referenced: bool,
}

#[derive(Debug)]
pub struct FileVmo {
    node: Weak<dyn VfsNode>,
    pages: IrqTicketLock<BTreeMap<usize, CachedPage>>,
    fills: IrqTicketLock<BTreeMap<usize, Arc<PageFill>>>,
    pub io_lock: AsyncMutex<()>,
    executing: AtomicUsize,
}

impl FileVmo {
    pub fn new(node: Weak<dyn VfsNode>) -> Arc<Self> {
        let cache = Arc::new(Self {
            node,
            pages: IrqTicketLock::new(BTreeMap::new()),
            fills: IrqTicketLock::new(BTreeMap::new()),
            io_lock: AsyncMutex::new(()),
            executing: AtomicUsize::new(0),
        });
        CACHES.lock().push(Arc::downgrade(&cache));
        cache
    }

    /// drops up to budget clean pages that nothing else holds
    fn evict_clean(&self, budget: usize) -> usize {
        let Some(_io) = self.io_lock.try_lock() else { return 0 };

        let mut freed = 0;
        self.pages.lock().retain(|_, page| {
            if freed >= budget {
                return true;
            }
            if page.writeback.is_some() || Arc::strong_count(&page.frame) != 1 {
                return true;
            }
            if page.referenced {
                page.referenced = false;
                return true;
            }
            freed += 1;
            false
        });
        freed
    }

    pub fn cached_frame(&self, offset: usize) -> Option<Arc<Frame4K>> {
        self.pages.lock().get_mut(&offset).map(|page| {
            page.referenced = true;
            Arc::clone(&page.frame)
        })
    }

    pub fn file_size(&self) -> Option<usize> { self.node.upgrade().map(|n| n.size()) }

    pub fn node(&self) -> Option<Arc<dyn VfsNode>> { self.node.upgrade() }

    pub fn is_executing(&self) -> bool { self.executing.load(Ordering::Acquire) != 0 }

    pub(super) fn begin_executing(&self) { self.executing.fetch_add(1, Ordering::AcqRel); }

    pub(super) fn end_executing(&self) { self.executing.fetch_sub(1, Ordering::AcqRel); }

    pub async fn get_frame_locked(&self, offset: usize, file_size: usize) -> Result<Arc<Frame4K>, VfsReadError> {
        if offset % PAGE_SIZE_4K != 0 {
            return Err(VfsReadError::InvalidArgument);
        }
        if let Some(frame) = self.cached_frame(offset) {
            return Ok(frame);
        };

        let frame = Arc::new(Frame4K::allocate_zeroed().ok_or(VfsReadError::OutOfMemory)?);
        let count = file_size.saturating_sub(offset).min(PAGE_SIZE_4K);

        if count != 0 {
            let node = self.node.upgrade().ok_or(VfsReadError::Io)?;
            let read = node.read_at_phys(offset, frame.phys(), count).await?;
            if read != count {
                return Err(VfsReadError::Io);
            }

            unsafe {
                (frame.virt() as *mut u8).add(count).write_bytes(0, PAGE_SIZE_4K - count);
            }
        }

        self.pages.lock().insert(offset, CachedPage { frame: Arc::clone(&frame), writeback: None, referenced: true });
        Ok(frame)
    }

    pub fn truncate_cached_locked(&self, new_size: usize, dirty_tail: Option<usize>) {
        let mut pages = self.pages.lock();
        pages.retain(|offset, _| *offset < new_size);

        let tail = new_size % PAGE_SIZE_4K;
        if tail != 0 {
            if let Some(page) = pages.get_mut(&(new_size - tail)) {
                unsafe { (page.frame.virt() as *mut u8).add(tail).write_bytes(0, PAGE_SIZE_4K - tail) };
                if !matches!(page.writeback, Some(FilePageWriteback::Page)) {
                    if let Some(offset) = dirty_tail {
                        page.writeback = Some(FilePageWriteback::TailBlock { offset });
                    } else if matches!(page.writeback, Some(FilePageWriteback::TailBlock { offset }) if offset >= tail) {
                        page.writeback = None;
                    }
                }
            }
        }
    }

    pub fn dirty_frames(&self) -> Vec<(usize, Arc<Frame4K>, FilePageWriteback)> {
        self.pages
            .lock()
            .iter()
            .filter_map(|(&offset, page)| page.writeback.map(|writeback| (offset, Arc::clone(&page.frame), writeback)))
            .collect()
    }

    pub fn mark_dirty(&self, offset: usize) -> Result<(), ()> {
        self.pages.lock().get_mut(&offset).ok_or(())?.writeback = Some(FilePageWriteback::Page);
        Ok(())
    }

    pub fn clear_dirty(&self, offset: usize) {
        if let Some(page) = self.pages.lock().get_mut(&offset) {
            page.writeback = None;
        }
    }

    pub fn pending_fill(&self, page_offset: usize) -> Option<Arc<PageFill>> { self.fills.lock().get(&page_offset).cloned() }

    pub fn start_or_join_fill_locked(self: &Arc<Self>, page_offset: usize) -> Result<Arc<PageFill>, VfsReadError> {
        debug_assert_eq!(page_offset % PAGE_SIZE_4K, 0);

        let (fill, node) = {
            let mut fills = self.fills.lock();
            if let Some(fill) = fills.get(&page_offset) {
                return Ok(Arc::clone(fill));
            }

            let node = self.node.upgrade().ok_or(VfsReadError::Io)?;
            let fill = Arc::new(PageFill::new());
            fills.insert(page_offset, Arc::clone(&fill));
            (fill, node)
        };

        let cache = Arc::clone(self);
        let producer = Arc::clone(&fill);
        Executor::new().spawn(async move {
            let result = {
                let _io = cache.io_lock.lock().await;
                let file_size = node.size();

                let result = if page_offset < file_size {
                    cache.get_frame_locked(page_offset, file_size).await.map(|_| ())
                } else {
                    // truncate moved eof while this task was waiting for io_lock.
                    // the readers will recheck the current size.
                    Ok(())
                };

                let removed = cache.fills.lock().remove(&page_offset);
                debug_assert!(removed.as_ref().is_some_and(|entry| Arc::ptr_eq(entry, &producer)));

                result
            };

            producer.finish(result);
        });

        Ok(fill)
    }
}

impl PagedBackingStore for FileVmo {
    fn request_page(&self, offset: usize) -> Result<usize, ()> {
        block_on(Box::pin(async {
            let _guard = self.io_lock.lock().await;
            let node = self.node.upgrade().ok_or(())?;
            let size = node.size();
            if offset >= size {
                return Err(());
            };

            let page_offset = offset - offset % PAGE_SIZE_4K;
            Ok(self.get_frame_locked(page_offset, size).await.map_err(|_| ())?.phys())
        }))
    }

    fn page_for_mapping(&self, _offset: usize) -> Result<MappingPage, ()> { Err(()) }
}

/// frees up to `want` cached file pages that are clean and unused. returns how many it freed
/// must not be called with a page cache lock or the pmm lock held.
pub fn reclaim_page_cache(want: usize) -> usize {
    let caches: Vec<Arc<FileVmo>> = {
        let mut caches = CACHES.lock();
        caches.retain(|cache| cache.strong_count() > 0);
        caches.iter().filter_map(Weak::upgrade).collect()
    };
    if caches.is_empty() {
        return 0;
    }

    let start = RECLAIM_CURSOR.fetch_add(1, Ordering::Relaxed) % caches.len();
    let mut freed = 0;
    for cache in caches.iter().cycle().skip(start).take(caches.len()) {
        if freed >= want {
            break;
        }
        freed += cache.evict_clean(want - freed);
    }
    freed
}
