use super::{
    checks, memory_layout::MEMORY, network, platform::UART_BASE, syscall_hooks, user_image,
};
use crate::drivers;
use core::{alloc::Layout, arch::asm, panic::PanicInfo};
use gabix_armv7::memory::heap::{self, KernelHeap};
use gabix_armv7::drivers::serial::pl011::Pl011;
use gabix_armv7::{
    memory, process, task as scheduler,
    userspace::{exec as user, syscall},
};
use gabix_kernel::device::BlockDevice;
use gabix_kernel::serial::{self, Write};
use gabix_kernel::{fs::ext2::Ext2, Platform};

#[global_allocator]
static ALLOCATOR: KernelHeap = KernelHeap::empty();

#[unsafe(no_mangle)]
extern "C" fn start_kernel() {
    unsafe { super::early_console::initialize() };
    let mut console = Pl011::new(UART_BASE);
    gabix_kernel::announce_boot(&mut console, Platform::ArmVirt);
    unsafe { boot_virt(&mut console) };
    gabix_armv7::semihosting::exit_qemu()
}

unsafe fn boot_virt(console: &mut impl serial::Write) {
    heap::init(&ALLOCATOR);
    let mut disk_user_entry = None;
    if checks::frame_is_reused() {
        console.write_line(b"gabix arm virt frame reused");
    }
    if memory::enable_identity_mapping(MEMORY) {
        console.write_line(b"gabix arm virt memory mapped");
    }
    checks::heap(console);
    checks::task_resume(console);
    drivers::timer::init();
    checks::preemption(console);
    checks::isolation(console);
    if let Some(mut block) = drivers::virtio::block::VirtioBlock::probe() {
        if let Ok(sector) = block.read_sector(1) {
            if sector.starts_with(b"GABIXARM") {
                console.write_line(b"gabix arm virt block read");
            }
        }
        if let Ok(filesystem) = Ext2::mount(block) {
            gabix_armv7::fs::mount(filesystem, 3);
            if let Some(file) = gabix_armv7::fs::read_boot_file("/known-block.bin") {
                if file.starts_with(b"gabix-known-disk-data\n") {
                    console.write_line(b"gabix arm virt file read");
                }
            }
            if let Some(image) = gabix_armv7::fs::read_boot_file("/init.elf") {
                disk_user_entry = user::load_elf(&image);
            }
        }
    }
    network::initialize(console);
    while drivers::timer::ticks() < 2 {
        asm!("wfi");
    }
    console.write_line(b"gabix arm virt timer advanced");

    if let Some(entry) = disk_user_entry.or_else(user_image::loaded_entry) {
        memory::allow_user_section(entry);
        memory::allow_user_section(user::USER_STACK_TOP - 1);
        user::enter(entry, user::USER_STACK_TOP);
    }
}

#[unsafe(no_mangle)]
extern "C" fn arm_irq_entry(_interrupted_status: u32) {
    unsafe {
        if drivers::timer::handle_interrupt() {
            scheduler::preempt_on_timer();
        }
    }
}

#[unsafe(no_mangle)]
extern "C" fn arm_svc_entry(frame: *mut syscall::UserFrame) {
    unsafe {
        syscall::dispatch(
            &mut *frame,
            &mut Pl011::new(UART_BASE),
            &syscall_hooks::HOOKS,
        )
    };
}

#[unsafe(no_mangle)]
unsafe extern "C" fn arm_memory_abort_entry(
    address: u32,
    status: u32,
    saved_status: u32,
    instruction: u32,
) -> ! {
    process::handle_memory_abort(address, status, saved_status, instruction != 0, || {
        Pl011::new(UART_BASE).write_line(b"gabix arm unexpected kernel memory abort");
    })
}

#[alloc_error_handler]
fn allocation_error(_: Layout) -> ! {
    loop {
        core::hint::spin_loop();
    }
}

#[panic_handler]
fn panic(_: &PanicInfo) -> ! {
    loop {
        core::hint::spin_loop();
    }
}
