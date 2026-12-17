#[macro_export]
macro_rules! impl_queue_methods {
    ($queue_type:ty, $item_type:ty, $head_field:ident, $tail_field:ident) => {
        $crate::impl_queue_methods!(@body $queue_type, $item_type, $head_field, $tail_field,
            |item: *mut $item_type| unsafe { core::ptr::addr_of_mut!((*item).next) });
    };
    // for items reachable through shared references, 'next' is an UnsafeCell
    ($queue_type:ty, $item_type:ty, $head_field:ident, $tail_field:ident, shared) => {
        $crate::impl_queue_methods!(@body $queue_type, $item_type, $head_field, $tail_field,
            |item: *mut $item_type| unsafe { (*item).next.get() });
    };
    (@body $queue_type:ty, $item_type:ty, $head_field:ident, $tail_field:ident, $link:expr) => {
        impl $queue_type {
            #[inline(always)]
            fn queue_link(item: *mut $item_type) -> *mut *mut $item_type { ($link)(item) }

            pub fn push(&mut self, item: *mut $item_type) {
                if item.is_null() {
                    return;
                }
                unsafe {
                    *Self::queue_link(item) = null_mut();
                    if self.$tail_field.is_null() {
                        self.$head_field = item;
                        self.$tail_field = item;
                    } else {
                        *Self::queue_link(self.$tail_field) = item;
                        self.$tail_field = item;
                    }
                    self.queue_length.fetch_add(1, Ordering::Relaxed);
                }
            }

            pub fn pop(&mut self) -> *mut $item_type {
                unsafe {
                    if self.$head_field.is_null() {
                        return null_mut();
                    }

                    let ret = self.$head_field;
                    self.$head_field = *Self::queue_link(ret);
                    if self.$head_field.is_null() {
                        self.$tail_field = null_mut();
                    }
                    *Self::queue_link(ret) = null_mut();
                    self.queue_length.fetch_sub(1, Ordering::Relaxed);
                    ret
                }
            }
        }
    };
}
