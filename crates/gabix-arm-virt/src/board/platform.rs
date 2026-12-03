pub(crate) const UART_BASE: usize = 0x0900_0000;
#[unsafe(no_mangle)]
static ARM_BOOT_LAYOUT: gabix_armv7::boot::BootLayout = gabix_armv7::boot::BootLayout {
    supervisor_stack_top: 0x47ff_0000,
    irq_stack_top: 0x47fe_0000,
    fault_uart_base: UART_BASE,
};
