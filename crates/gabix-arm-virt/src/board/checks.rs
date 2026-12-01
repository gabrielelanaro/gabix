use gabix_armv7::drivers::serial::pl011::Pl011;
use gabix_armv7::{process, task};
use gabix_kernel::memory::FrameAllocator;
use gabix_kernel::BootConsole;

static mut FRAMES: FrameAllocator = FrameAllocator::empty();

pub(super) unsafe fn frame_is_reused() -> bool {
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

pub(super) fn heap(console: &mut Pl011) {
    let boxed = alloc::boxed::Box::new(40u32);
    let mut values = alloc::vec::Vec::new();
    values.extend_from_slice(&[1u32, 1]);
    if *boxed + values.iter().sum::<u32>() == 42 {
        console.write_line(b"gabix arm virt heap allocated");
    }
}

pub(super) unsafe fn task_resume(console: &mut Pl011) {
    if task::boot_checks::task_resumes() {
        console.write_line(b"gabix arm virt task resumed");
    }
}

pub(super) unsafe fn preemption(console: &mut Pl011) {
    if task::boot_checks::timer_preempts_tasks() {
        console.write_line(b"gabix arm timer preempted two non-yielding tasks");
    } else {
        console.write_line(b"gabix arm preemption check failed");
    }
}

pub(super) unsafe fn isolation(console: &mut Pl011) {
    if process::isolation_check::verify_isolation(
        0x4001_0000,
        || {},
        |line| console.write_line(line),
    ) {
        console.write_line(b"gabix arm isolated userspace processes passed");
        console.write_line(b"gabix arm user faults contained; peer process survived");
    } else {
        console.write_line(b"gabix arm process isolation FAILED");
    }
}
