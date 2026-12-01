//! Short IRQ-safe critical sections for the single-core ARM kernel.

use core::{
    arch::asm,
    sync::atomic::{compiler_fence, Ordering},
};

/// Masks IRQs for the guard's lifetime and restores the previous IRQ state.
pub struct IrqGuard {
    irq_was_enabled: bool,
}

impl gabix_kernel::sync::InterruptGuard for IrqGuard {
    fn enter() -> Self {
        Self::enter()
    }
}

impl IrqGuard {
    pub fn enter() -> Self {
        let status: u32;
        unsafe {
            asm!("mrs {status}, cpsr", "cpsid i", status = out(reg) status, options(nostack));
        }
        compiler_fence(Ordering::SeqCst);
        Self {
            irq_was_enabled: status & (1 << 7) == 0,
        }
    }
}

impl Drop for IrqGuard {
    fn drop(&mut self) {
        compiler_fence(Ordering::SeqCst);
        if self.irq_was_enabled {
            unsafe {
                asm!("cpsie i", options(nostack, preserves_flags));
            }
        }
    }
}

pub type IrqMutex<T> = gabix_kernel::sync::IrqMutex<T, IrqGuard>;
