use alloc::alloc::dealloc;
use alloc::sync::Arc;
use core::alloc::Layout;
use core::ptr::drop_in_place;
use core::sync::atomic::{
    AtomicUsize,
    Ordering,
};

use hal::context::deallocate_extended_context;

use crate::memory::reclaim_boot_memory;
use crate::sched::Thread;
use crate::sched::scheduler::{GRAVEYARD, ZOMBIES};
use crate::time::sleep;

pub static BOOT_THREADS: AtomicUsize = AtomicUsize::new(1); // kmain 

pub extern "C" fn reaper_daemon(_arg: usize) -> ! {
    loop {
        // the whole graveyard is about to be scanned, so older signals are stale
        while ZOMBIES.try_wait() {}
        let budget = GRAVEYARD.lock().queue_length.load(Ordering::Relaxed);
        let mut made_progress = false;

        for _ in 0..budget {
            let zombie = GRAVEYARD.lock().pop();
            if zombie.is_null() {
                break;
            };

            unsafe {
                let target = &(*zombie).wake_target;
                target.detach();
                if let Some(object) = (*zombie).handle.as_ref() {
                    object.detach()
                };
            }

            if unsafe { (*zombie).reap_pins.load(Ordering::Acquire) } != 0 {
                #[cfg(feature = "diagnostics")]
                let tid = unsafe { (*zombie).thread_id };
                GRAVEYARD.lock().push(zombie);
                #[cfg(feature = "diagnostics")]
                crate::tests::note_thread_reap_deferred(tid);
                continue;
            }

            let cleanup = unsafe {
                let thread = &*zombie;
                if let Some(stack) = thread.managed_user_stack.as_ref() {
                    let mut slot = thread.process.vmm.write();
                    match slot.as_mut() {
                        Some(vmm) => vmm.release_managed_stack(stack),
                        None => Ok(()),
                    }
                } else {
                    Ok(())
                }
            };

            if let Err(e) = cleanup {
                let _ = e;
                GRAVEYARD.lock().push(zombie);
                continue;
            }

            reap_thread(zombie);
            made_progress = true;
        }

        if budget == 0 {
            ZOMBIES.wait();
        } else if !made_progress {
            sleep(1_000_000);
        }
    }
}

fn reap_thread(thread: *mut Thread) {
    unsafe {
        // bootstrap thread (stack base is 0) so cannot be free by the standard heap
        #[cfg(feature = "diagnostics")]
        let tid = (*thread).thread_id;
        let proc = Arc::clone(&(*thread).process);
        if (*thread).stack_base == 0 {
            drop_in_place(thread);
            proc.finish_thread_reap();
            if BOOT_THREADS.fetch_sub(1, Ordering::AcqRel) == 1 {
                reclaim_boot_memory();
            }
            return;
        }

        let stack_base = (*thread).stack_base as *mut u8;
        let stack_size = (*thread).stack_size;
        let extended_context = (*thread).extended_context;
        let stack_layout = Layout::from_size_align(stack_size, 4096).expect("invalid thread stack layout");
        dealloc(stack_base, stack_layout);

        deallocate_extended_context(extended_context).expect("failed to deallocate thread extended context");
        drop_in_place(thread);
        let tcb_layout = Layout::new::<Thread>();
        dealloc(thread as *mut u8, tcb_layout);
        proc.finish_thread_reap();

        #[cfg(feature = "diagnostics")]
        crate::tests::note_thread_reaped(tid);
    }
}
