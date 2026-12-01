use gabix_kernel::BootConsole;

// Register offsets below are word indices because base points to u32.
const UART_FLAGS_WORD: usize = 0x18 / core::mem::size_of::<u32>();
const UART_BUSY: u32 = 1 << 3;
const TX_FIFO_FULL: u32 = 1 << 5;
const RX_FIFO_EMPTY: u32 = 1 << 4;

/// Polling access to a PL011. Board startup configures it before use.
/// Multiple handles do not serialize access; callers own that coordination.
pub struct Pl011 {
    base: *mut u32,
}

impl Pl011 {
    /// Caller must supply an accessible, aligned PL011 register base.
    /// Construction performs no device discovery or register initialization.
    pub const fn new(base: usize) -> Self {
        Self {
            base: base as *mut u32,
        }
    }

    /// Configure the boot console for eight-bit words and enable both FIFOs.
    ///
    /// Safety: base must address the board's PL011, with exclusive access during setup.
    pub unsafe fn initialize(base: usize, integer_divisor: u32, fractional_divisor: u32) {
        const CONTROL: usize = 0x30 / 4;
        const INTERRUPT_CLEAR: usize = 0x44 / 4;
        const INTEGER_BAUD: usize = 0x24 / 4;
        const FRACTIONAL_BAUD: usize = 0x28 / 4;
        const LINE_CONTROL: usize = 0x2c / 4;
        const EIGHT_BITS_WITH_FIFO: u32 = (3 << 5) | (1 << 4);
        const ENABLE_TX_RX: u32 = 1 | (1 << 8) | (1 << 9);

        let registers = base as *mut u32;
        registers.add(CONTROL).write_volatile(0);
        registers.add(INTERRUPT_CLEAR).write_volatile(0x7ff);
        registers.add(INTEGER_BAUD).write_volatile(integer_divisor);
        registers.add(FRACTIONAL_BAUD).write_volatile(fractional_divisor);
        registers.add(LINE_CONTROL).write_volatile(EIGHT_BITS_WITH_FIFO);
        registers.add(CONTROL).write_volatile(ENABLE_TX_RX);
    }

    pub fn read_blocking(&mut self) -> u8 {
        loop {
            if let Some(byte) = self.try_read_byte() {
                return byte;
            }
            core::hint::spin_loop();
        }
    }

    /// Read at most one queued byte. Receive error bits are discarded.
    pub fn try_read_byte(&mut self) -> Option<u8> {
        unsafe {
            if core::ptr::read_volatile(self.base.add(UART_FLAGS_WORD)) & RX_FIFO_EMPTY != 0 {
                None
            } else {
                Some(core::ptr::read_volatile(self.base) as u8)
            }
        }
    }

    pub fn write(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.write_byte(byte);
        }
    }

    /// Wait until the last byte has left the transmitter.
    pub fn flush(&mut self) {
        unsafe {
            while core::ptr::read_volatile(self.base.add(UART_FLAGS_WORD)) & UART_BUSY != 0 {
                core::hint::spin_loop();
            }
        }
    }
}

impl BootConsole for Pl011 {
    // Wait without a timeout for FIFO room, then enqueue the byte. This does
    // not wait for the final serial bit to leave the UART.
    fn write_byte(&mut self, byte: u8) {
        unsafe {
            while core::ptr::read_volatile(self.base.add(UART_FLAGS_WORD)) & TX_FIFO_FULL != 0 {}
            core::ptr::write_volatile(self.base, byte as u32);
        }
    }
}
