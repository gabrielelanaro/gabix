#![no_std]
#![no_main]
#![feature(alloc_error_handler)]

extern crate alloc;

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

use board::{platform::*, startup::*};

gabix_armv7::entry_point!(
    start_kernel, "../../gabix-armv7/src/boot",
    UART_BASE, board::early_console::initialize, SVC_STACK_TOP, IRQ_STACK_TOP, SEMIHOSTING,
    arm_irq_entry, arm_svc_entry, arm_memory_abort_entry
);
