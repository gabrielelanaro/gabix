use gabix_kernel::Platform;

pub use gabix_arm_pi2::drivers::serial::UART_BASE;
pub const SVC_STACK_TOP: u32 = 0x0800_0000;
pub const IRQ_STACK_TOP: u32 = 0x07fe_0000;
pub(crate) const PLATFORM: Platform = Platform::RaspberryPi2B;

pub const SEMIHOSTING: u32 = 0;

pub fn reset() -> ! {
    crate::drivers::watchdog::bcm2835::reset()
}
