use gabix_armv7::boot::BootLayout;
use gabix_kernel::Platform;

pub use gabix_arm_pi2::drivers::serial::UART_BASE;
pub(crate) const SVC_STACK_TOP: u32 = 0x0800_0000;
pub(crate) const PLATFORM: Platform = Platform::RaspberryPi2B;

#[unsafe(no_mangle)]
static ARM_BOOT_LAYOUT: BootLayout = BootLayout {
    supervisor_stack_top: SVC_STACK_TOP,
    irq_stack_top: 0x07fe_0000,
    fault_uart_base: UART_BASE,
};

pub fn reset() -> ! {
    crate::drivers::watchdog::bcm2835::reset()
}
