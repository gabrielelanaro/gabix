#![no_std]
#![no_main]
#![feature(alloc_error_handler)]
#[path = "../src/memory_layout.rs"]
mod memory_layout;


extern crate alloc;

use gabix_armv7::allocator::IrqLockedHeap;

#[global_allocator]
static ALLOCATOR: IrqLockedHeap = IrqLockedHeap::empty();

use gabix_armv7::memory;

use alloc::boxed::Box;
use core::alloc::Layout;
use core::panic::PanicInfo;

core::arch::global_asm!(include_str!("pi2_allocator_probe.S"));

const UART_BASE: usize = 0x3f20_1000;
const UART_FLAGS: usize = UART_BASE + 0x18;
const UART_TX_FULL: u32 = 1 << 5;

// S/M/I/A report SMP-bit readback, identity-map probe, allocator initialization and one
// Box value. The infinite loop retains the Box; deallocation is not tested.
#[no_mangle]
extern "C" fn pi2_allocator_probe_main() -> ! {
    let smp_enabled = unsafe { memory::enable_smp() };
    write_byte(if smp_enabled { b'S' } else { b'E' });
    if !smp_enabled {
        loop {
            core::hint::spin_loop();
        }
    }

    let mapped = unsafe { memory::enable_identity_mapping(memory_layout::MEMORY) };
    write_byte(if mapped { b'M' } else { b'E' });
    if !mapped {
        loop {
            core::hint::spin_loop();
        }
    }

    unsafe {
        ALLOCATOR.init();
    }
    write_byte(b'I');
    let value = Box::new(42u32);
    write_byte(if *value == 42 { b'A' } else { b'E' });
    loop {
        core::hint::spin_loop();
    }
}

fn write_byte(byte: u8) {
    unsafe {
        while core::ptr::read_volatile(UART_FLAGS as *const u32) & UART_TX_FULL != 0 {}
        core::ptr::write_volatile(UART_BASE as *mut u32, byte as u32);
    }
}

#[alloc_error_handler]
fn allocation_error(_: Layout) -> ! {
    write_byte(b'E');
    loop {
        core::hint::spin_loop();
    }
}

#[panic_handler]
fn panic(_: &PanicInfo) -> ! {
    write_byte(b'E');
    loop {
        core::hint::spin_loop();
    }
}
