#![no_std]
#![no_main]
#![feature(alloc_error_handler)]

extern crate alloc;

use board::{platform::*, startup::*};

mod board;
mod drivers;
#[cfg(not(target_vendor = "qemu"))]
mod boot;
#[cfg(not(target_vendor = "qemu"))]
mod diagnostics;
#[cfg(not(target_vendor = "qemu"))]
mod management;
#[cfg(not(target_vendor = "qemu"))]
mod update;
mod user_program;

gabix_armv7::entry_point!(
    start_kernel, "../../gabix-armv7/src/boot",
    UART_BASE, gabix_arm_pi2::drivers::serial::initialize_boot_uart, SVC_STACK_TOP, IRQ_STACK_TOP, SEMIHOSTING,
    arm_irq_entry, arm_svc_entry, arm_memory_abort_entry
);
