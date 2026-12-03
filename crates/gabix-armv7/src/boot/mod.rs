//! ARM kernel entry. Each board supplies `ARM_BOOT_LAYOUT` and the C-ABI
//! symbols `start_kernel`, `arm_irq_entry`, `arm_svc_entry`, and `arm_memory_abort_entry`.
use core::arch::global_asm;
use core::mem::offset_of;

#[repr(C)]
pub struct BootLayout {
    pub supervisor_stack_top: u32,
    pub irq_stack_top: u32,
    pub fault_uart_base: usize,
}

global_asm!(
    include_str!("reset.S"), include_str!("vectors.S"),
    svc_stack = const offset_of!(BootLayout, supervisor_stack_top),
    irq_stack = const offset_of!(BootLayout, irq_stack_top),
    fault_uart = const offset_of!(BootLayout, fault_uart_base),
);
