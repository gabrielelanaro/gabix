#![no_std]
#![no_main]
#![feature(alloc_error_handler)]

extern crate alloc;

mod allocator;
mod arch;
mod drivers;
mod elf;
mod exec;
mod frame_allocator;
mod fs;
mod memory;
mod net;
mod process;
mod syscall;
mod task;

#[cfg(target_vendor = "qemu")]
use crate::drivers::debug::isa_debug_exit as qemu_exit;
use crate::drivers::{display::vga_text as vga_buffer, serial::uart16550 as serial};
use bootloader::BootInfo;
use core::alloc::Layout;
use core::panic::PanicInfo;

#[cfg(target_vendor = "qemu")]
#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    unsafe {
        vga_buffer::WRITER.force_unlock();
        serial::SERIAL1.force_unlock();
    }
    println!("[panic] {}", info);
    qemu_exit::exit_qemu(qemu_exit::EXIT_FAILURE);
}

#[cfg(not(target_vendor = "qemu"))]
#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    unsafe {
        vga_buffer::WRITER.force_unlock();
        serial::SERIAL1.force_unlock();
    }
    println!("[panic] {}", info);
    arch::halt()
}

#[alloc_error_handler]
fn alloc_error(layout: Layout) -> ! {
    panic!(
        "allocation failed: size={}, align={}",
        layout.size(),
        layout.align()
    );
}

#[no_mangle]
pub extern "C" fn _start(boot_info: &'static BootInfo) -> ! {
    arch::boot::start_kernel(boot_info)
}
