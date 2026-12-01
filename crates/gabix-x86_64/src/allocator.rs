use crate::arch::interrupts::IrqGuard;
use gabix_kernel::memory::heap::IrqLockedHeap;

/// The kernel's global allocator. Marking this `#[global_allocator]` means
/// every `Box::new`, `vec!`, `String::from`, etc. in the kernel routes
/// through it.
///
/// Starts empty (no heap region). `memory::init_heap` calls
/// `init(start, size)` once the heap pages are mapped.
#[global_allocator]
static ALLOCATOR: IrqLockedHeap<IrqGuard> = IrqLockedHeap::empty();

/// Initialize the heap after its virtual pages have been mapped.
///
/// # Safety
///
/// The heap range must be mapped, writable, and exclusively owned by
/// this allocator.
pub(crate) unsafe fn init(heap_bottom: *mut u8, heap_size: usize) {
    ALLOCATOR.init(heap_bottom, heap_size);
}
