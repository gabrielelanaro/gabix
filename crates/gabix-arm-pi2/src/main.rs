#![no_std]
#![no_main]

extern crate alloc;

use board::platform::PLATFORM;
use board::startup::{boot_pi, initialize_pi_memory};
use gabix_arm_pi2::drivers::serial::{setup_uart, UartFormat, UartPins, UartSettings};
use gabix_kernel::announce_boot;

mod board;
mod drivers;
mod boot;
mod diagnostics;
mod management;
mod update;
mod user_program;

// ARM reset assembly has set the stacks and cleared .bss. Only core 0 enters Rust.
#[unsafe(no_mangle)]
extern "C" fn start_kernel() {
    let settings = UartSettings { baud_rate: 115_200, format: UartFormat::EightNOne };
    let mut console = unsafe { setup_uart(UartPins::Gpio14And15, settings) }
        .expect("invalid Pi boot UART settings");
    announce_boot(&mut console, PLATFORM);
    unsafe {
        initialize_pi_memory(&mut console);
        boot_pi(&mut console);
    }
}
