use crate::interrupts::IrqGuard;

pub type KernelHeap = gabix_kernel::memory::heap::IrqLockedHeap<IrqGuard>;

const HEAP_SIZE: usize = 1024 * 1024;

#[repr(C, align(16))]
struct HeapStorage([u8; HEAP_SIZE]);

static mut HEAP_STORAGE: HeapStorage = HeapStorage([0; HEAP_SIZE]);

/// Initialize the static ARM heap once after exclusive startup ownership is established.
pub unsafe fn init(heap: &'static KernelHeap) {
    heap.init(core::ptr::addr_of_mut!(HEAP_STORAGE).cast(), HEAP_SIZE);
}
