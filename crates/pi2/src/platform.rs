use gabix_kernel::Platform;

pub const UART_BASE: usize = 0x3f20_1000;
pub const GPIO_BASE: usize = 0x3f20_0000;
pub const SVC_STACK_TOP: u32 = 0x0800_0000;
pub const IRQ_STACK_TOP: u32 = 0x07fe_0000;
pub const PLATFORM: Platform = Platform::RaspberryPi2B;

#[cfg(any(feature = "pi-hardware", feature = "pi-lifecycle", feature = "pi-uart-user"))]
pub const SEMIHOSTING: u32 = 0;
#[cfg(not(any(feature = "pi-hardware", feature = "pi-lifecycle", feature = "pi-uart-user")))]
pub const SEMIHOSTING: u32 = 1;

pub fn reset() -> ! {
    crate::drivers::watchdog::bcm2835::reset()
}
