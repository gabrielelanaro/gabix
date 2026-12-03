use crate::sync::InterruptGuard;
use core::{
    alloc::{GlobalAlloc, Layout},
    marker::PhantomData,
};
use linked_list_allocator::LockedHeap;

pub struct IrqLockedHeap<G> {
    inner: LockedHeap,
    guard: PhantomData<fn() -> G>,
}

impl<G: InterruptGuard> IrqLockedHeap<G> {
    pub const fn empty() -> Self {
        Self {
            inner: LockedHeap::empty(),
            guard: PhantomData,
        }
    }

    /// # Safety
    /// Initialize once with an exclusively owned, mapped, writable heap region.
    pub unsafe fn init(&self, base: *mut u8, size: usize) {
        let _guard = G::enter();
        self.inner.lock().init(base, size);
    }
}

unsafe impl<G: InterruptGuard> GlobalAlloc for IrqLockedHeap<G> {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let _guard = G::enter();
        self.inner.alloc(layout)
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        let _guard = G::enter();
        self.inner.dealloc(ptr, layout);
    }
}
