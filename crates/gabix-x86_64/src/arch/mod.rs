//! x86-64 CPU initialization and interrupt machinery.

use core::sync::atomic::Ordering;

pub mod boot;
pub mod context;
pub(crate) mod gdt;
pub mod interrupts;
pub mod paging;
pub mod syscall;

pub(crate) fn timer_ticks() -> usize {
    interrupts::TICKS.load(Ordering::Relaxed)
}

/// Wait repeatedly with the current interrupt-enable state unchanged. Enabled
/// interrupts can wake HLT and run handlers before the next iteration.
pub(crate) fn halt() -> ! {
    loop {
        ::x86_64::instructions::hlt();
    }
}
