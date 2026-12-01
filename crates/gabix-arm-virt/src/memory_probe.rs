use gabix_kernel::memory::FrameAllocator;

static mut FRAMES: FrameAllocator = FrameAllocator::empty();

pub unsafe fn frame_is_reused() -> bool {
    let frames = &mut *core::ptr::addr_of_mut!(FRAMES);
    frames.reset(0x4000_0000, 0x4800_0000);
    // Keep the two fixed process allocations out of the frame allocator.
    frames.add_usable_range(0x4010_0000, 0x4200_0000);
    frames.add_usable_range(0x4240_0000, 0x47f0_0000);

    let first = frames.allocate().expect("ARM virt has usable RAM");
    let second = frames.allocate().expect("ARM virt has a second frame");
    frames.deallocate(first);
    let reused = frames.allocate().expect("released frame is reusable");

    first == reused && first != second
}
