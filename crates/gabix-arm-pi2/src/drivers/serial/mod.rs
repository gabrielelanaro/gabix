//! Pi 2 UART wiring and configuration.
use gabix_armv7::drivers::serial::pl011::Pl011;
use gabix_kernel::serial;

pub const UART_BASE: usize = 0x3f20_1000;
const GPIO_BASE: usize = 0x3f20_0000;
// Must match init_uart_clock in boot/config.txt on real hardware.
const UART_CLOCK_HZ: u32 = 3_000_000;

#[derive(Clone, Copy)]
pub enum UartPins {
    Gpio14And15,
}

#[derive(Clone, Copy)]
pub enum UartFormat {
    EightNOne,
}

#[derive(Clone, Copy)]
pub struct UartSettings {
    pub baud_rate: u32,
    pub format: UartFormat,
}

#[derive(Debug, PartialEq, Eq)]
pub enum UartError {
    InvalidBaudRate,
}

/// Entry point for the kernel's startup assembly, before its Rust entry.
///
/// # Safety
/// The Pi 2 UART and GPIO registers must be mapped and exclusively owned.
pub unsafe extern "C" fn initialize_boot_uart() {
    let settings = UartSettings { baud_rate: 115_200, format: UartFormat::EightNOne };
    if setup_uart(UartPins::Gpio14And15, settings).is_err() {
        loop { core::hint::spin_loop(); }
    }
}

/// Configure the Pi 2 GPIO route and PL011, returning a serial port.
///
/// # Safety
/// The GPIO and UART registers must be mapped and exclusively owned.
pub unsafe fn setup_uart(pins: UartPins, settings: UartSettings) -> Result<impl serial::Read + serial::Write, UartError> {
    let (integer, fractional) = baud_divisors(UART_CLOCK_HZ, settings.baud_rate)?;
    route_uart_to_gpio(pins);
    configure_uart(settings.format, integer, fractional);
    Ok(Pl011::new(UART_BASE))
}

fn baud_divisors(clock_hz: u32, baud_rate: u32) -> Result<(u32, u32), UartError> {
    if baud_rate == 0 {
        return Err(UartError::InvalidBaudRate);
    }
    // PL011 divisor is clock / (16 * baud), with six fractional bits.
    let scaled = (u64::from(clock_hz) * 4 + u64::from(baud_rate) / 2) / u64::from(baud_rate);
    let integer = scaled / 64;
    if !(1..=u64::from(u16::MAX)).contains(&integer) {
        return Err(UartError::InvalidBaudRate);
    }
    Ok((integer as u32, (scaled % 64) as u32))
}

unsafe fn route_uart_to_gpio(pins: UartPins) {
    match pins {
        UartPins::Gpio14And15 => {
            let select = (GPIO_BASE + 0x04) as *mut u32;
            let fields = (7 << 12) | (7 << 15);
            let alt0 = (4 << 12) | (4 << 15);
            select.write_volatile((select.read_volatile() & !fields) | alt0);
        }
    }
}

unsafe fn configure_uart(format: UartFormat, integer: u32, fractional: u32) {
    match format {
        UartFormat::EightNOne => Pl011::initialize(UART_BASE, integer, fractional),
    }
}

#[cfg(test)]
mod tests {
    use super::{baud_divisors, UartError};

    #[test]
    fn computes_pi2_115200_divisors() {
        assert_eq!(baud_divisors(3_000_000, 115_200), Ok((1, 40)));
    }

    #[test]
    fn rejects_out_of_range_baud_rates() {
        assert_eq!(baud_divisors(3_000_000, 0), Err(UartError::InvalidBaudRate));
        assert_eq!(baud_divisors(3_000_000, 1_000_000), Err(UartError::InvalidBaudRate));
        assert_eq!(baud_divisors(3_000_000, 1), Err(UartError::InvalidBaudRate));
    }
}
