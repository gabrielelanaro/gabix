#![no_std]
#![no_main]

use gabix_arm_pi2::board::{platform::*, startup::*};

gabix_armv7::entry_point!(
    start_kernel, "../../../../gabix-armv7/src/boot",
    UART_BASE, gabix_arm_pi2::board::early_console::initialize, SVC_STACK_TOP, IRQ_STACK_TOP, SEMIHOSTING,
    arm_irq_entry, arm_svc_entry, arm_memory_abort_entry
);
