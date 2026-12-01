#![no_std]

extern crate alloc;

pub mod allocator;
pub mod console;
mod context;
pub mod drivers;
pub mod fs;
pub mod interrupts;
pub mod memory;
pub mod network;
pub mod process;
pub mod scheduler;
pub mod semihosting;
pub mod syscall;
pub mod user;

/// Bind the shared reset and exception assembly to one board binary.
#[macro_export]
macro_rules! entry_point {
    ($entry:path, $assembly:expr, $uart:expr, $gpio:expr, $stack:expr, $irq_stack:expr,
     $semihosting:expr, $irq:path, $svc:path, $abort:path) => {
        core::arch::global_asm!(
            $assembly,
            uart_base = const $uart,
            gpio_base = const $gpio,
            configure_gpio = const ($gpio != 0) as u32,
            stack_top = const $stack,
            irq_stack_top = const $irq_stack,
            rust_entry = sym $entry,
            irq_entry = sym $irq,
            svc_entry = sym $svc,
            memory_abort_entry = sym $abort,
            semihosting = const $semihosting,
        );
    };
}
