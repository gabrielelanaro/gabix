use super::platform::UART_BASE;
use gabix_armv7::drivers::serial::pl011::Pl011;

pub(crate) unsafe extern "C" fn initialize() {
    Pl011::initialize(UART_BASE, 1, 40);
}
