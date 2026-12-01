#![no_std]
#![no_main]
#![feature(alloc_error_handler)]

extern crate alloc;

mod drivers;
mod memory_probe;
mod user_image;

use core::{alloc::Layout, arch::asm, panic::PanicInfo};
use gabix_armv7::memory::heap::{self, KernelHeap};

#[global_allocator]
static ALLOCATOR: KernelHeap = KernelHeap::empty();

use gabix_kernel::BootConsole;
use gabix_armv7::drivers::serial::pl011::Pl011;
use gabix_armv7::{memory, process, task as scheduler, semihosting, userspace::{syscall, exec as user}};
use gabix_kernel::net::dhcp_client::{DhcpSession, NetworkEvent};
use gabix_kernel::{device::FrameDevice, fs::ext2::Ext2, Platform};

const UART_BASE: usize = 0x0900_0000;
const MEMORY: memory::MemoryLayout = memory::MemoryLayout {
    cacheable_ram: (0x4000_0000, 0x4800_0000),
    bootstrap_user_physical_base: None,
    process_physical_base: 0x4200_0000,
};
const BOOT_DHCP_TRANSACTION_ID: u32 = 0x4741_4258;

gabix_armv7::entry_point!(
    start_kernel, "../../gabix-armv7/src/boot",
    UART_BASE, initialize_console, 0x47ff_0000u32, 0x47fe_0000u32, 1u32,
    arm_irq_entry, arm_svc_entry, arm_memory_abort_entry
);

unsafe extern "C" fn initialize_console() {
    Pl011::initialize(UART_BASE, 1, 40);
}

extern "C" fn start_kernel() {
    let mut console = Pl011::new(UART_BASE);
    gabix_kernel::announce_boot(&mut console, Platform::ArmVirt);
    unsafe { boot_virt(&mut console) };
}

unsafe fn boot_virt(console: &mut Pl011) {
    heap::init(&ALLOCATOR);
    let mut disk_user_entry = None;
    if memory_probe::frame_is_reused() {
        console.write_line(b"gabix arm virt frame reused");
    }
    if memory::enable_identity_mapping(MEMORY) {
        console.write_line(b"gabix arm virt memory mapped");
    }
    let boxed = alloc::boxed::Box::new(40u32);
    let mut values = alloc::vec::Vec::new();
    values.extend_from_slice(&[1u32, 1]);
    if *boxed + values.iter().sum::<u32>() == 42 {
        console.write_line(b"gabix arm virt heap allocated");
    }
    if scheduler::boot_checks::task_resumes() {
        console.write_line(b"gabix arm virt task resumed");
    }
    drivers::timer::init();
    if scheduler::boot_checks::timer_preempts_tasks() {
        console.write_line(b"gabix arm timer preempted two non-yielding tasks");
    } else {
        console.write_line(b"gabix arm preemption check failed");
    }
    if process::isolation_check::verify_isolation(0x4001_0000, || {}, |line| console.write_line(line)) {
        console.write_line(b"gabix arm isolated userspace processes passed");
        console.write_line(b"gabix arm user faults contained; peer process survived");
    } else {
        console.write_line(b"gabix arm process isolation FAILED");
    }
    if let Some(mut block) = drivers::virtio::block::VirtioBlock::probe() {
        if let Some(sector) = block.try_read_sector(1) {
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
    if let Some(mut network) = drivers::virtio::network::VirtioNet::probe() {
        let mut session = DhcpSession::new(network.mac_address(), BOOT_DHCP_TRANSACTION_ID);
        let mut frame = [0u8; 29];
        frame[..6].fill(0xff);
        frame[6..12].copy_from_slice(&network.mac_address());
        frame[12..14].copy_from_slice(&0x88b5u16.to_be_bytes());
        frame[14..].copy_from_slice(b"gabix-arm-frame");
        network.transmit(&frame);
        session.send_discover(&mut network);
        let deadline = drivers::timer::ticks() + 10;
        while drivers::timer::ticks() < deadline {
            if let Some(received) = network.receive() {
                let bytes = received.bytes();
                if bytes.len() >= 30 && bytes[14..].starts_with(b"gabix-host-frame") {
                    console.write_line(b"gabix arm virt frame received");
                }
                if matches!(
                    session.handle_frame(&mut network, bytes),
                    NetworkEvent::Configured
                ) {
                    console.write_line(b"gabix arm virt dhcp configured");
                }
            }
            asm!("wfi");
        }
    }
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

extern "C" fn arm_irq_entry() {
    unsafe {
        if drivers::timer::handle_interrupt() {
            scheduler::preempt_on_timer();
        }
    }
}

unsafe fn exit_user(_: &mut syscall::UserFrame) -> u32 {
    semihosting::exit_qemu()
}

const SYSCALL_HOOKS: syscall::SyscallHooks = syscall::SyscallHooks {
    reset: semihosting::exit_qemu,
    exit: exit_user,
    extension: None,
};

extern "C" fn arm_svc_entry(frame: *mut syscall::UserFrame) {
    unsafe { syscall::dispatch(&mut *frame, &mut Pl011::new(UART_BASE), &SYSCALL_HOOKS) };
}

unsafe extern "C" fn arm_memory_abort_entry(address: u32, status: u32, saved_status: u32, instruction: u32) -> ! {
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
