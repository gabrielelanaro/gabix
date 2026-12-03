use crate::interrupts::IrqGuard;

pub type KernelHeap = gabix_kernel::memory::heap::IrqLockedHeap<IrqGuard>;

const HEAP_SIZE: usize = 1024 * 1024;

#[repr(C, align(16))]
struct HeapStorage([u8; HEAP_SIZE]);

static mut HEAP_STORAGE: HeapStorage = HeapStorage([0; HEAP_SIZE]);

/// # Safety
/// Call only once, with exclusive ownership of the static heap storage.
pub unsafe fn init(heap: &'static KernelHeap) {
    heap.init(core::ptr::addr_of_mut!(HEAP_STORAGE).cast(), HEAP_SIZE);
}
