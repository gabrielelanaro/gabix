use gabix_armv7::drivers::serial::pl011::Pl011;

pub const UART_BASE: usize = 0x3f20_1000;
const GPIO_BASE: usize = 0x3f20_0000;

/// Reset entry calls this on the primary core after establishing the stack and clearing BSS.
pub unsafe extern "C" fn initialize() {
    let select = (GPIO_BASE + 0x04) as *mut u32;
    let pins = (7 << 12) | (7 << 15);
    let uart_alt0 = (4 << 12) | (4 << 15);
    select.write_volatile((select.read_volatile() & !pins) | uart_alt0);
    // The firmware config selects a 3 MHz UART clock; these divisors select 115200 baud.
    Pl011::initialize(UART_BASE, 1, 40);
}
