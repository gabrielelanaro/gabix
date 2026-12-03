//! Minimal 16550 UART (serial port) driver for COM1.
//!
//! QEMU's `-serial stdio` connects the host's stdout to this UART, so
//! anything we write here lands in the terminal we ran `cargo run` in.
//! We mirror all `println!` output to serial so we can capture it to a
//! file — the VGA screen scrolls, but a file does not.

use crate::arch::interrupts::IrqMutex;
use core::fmt;
use gabix_kernel::serial;
use lazy_static::lazy_static;
use x86_64::instructions::port::Port;

/// I/O port base for COM1 (the first serial port, historically the
/// "modem port"). This driver assumes the conventional 0x3F8 mapping.
const COM1_BASE: u16 = 0x3F8;

pub(crate) struct SerialPort {
    data: Port<u8>,
}

impl fmt::Write for SerialPort {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        for byte in s.bytes() {
            self.write_byte(byte);
        }
        Ok(())
    }
}

impl serial::Write for SerialPort {
    fn write(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.write_byte(byte);
        }
    }

    fn flush(&mut self) {
        const LINE_STATUS: u16 = COM1_BASE + 5;
        const TRANSMITTER_EMPTY: u8 = 1 << 6;
        let mut status = Port::<u8>::new(LINE_STATUS);
        while unsafe { status.read() } & TRANSMITTER_EMPTY == 0 {
            core::hint::spin_loop();
        }
    }
}

impl SerialPort {
    /// Construct a port handle; baud rate, line format and UART control are unchanged.
    const fn new() -> Self {
        SerialPort {
            data: Port::new(COM1_BASE),
        }
    }

    pub(crate) fn write_byte(&mut self, byte: u8) {
        // Submit directly to the data register without polling transmitter status.
        // This driver relies on the UART setup inherited from boot and does not
        // guarantee delivery when the transmitter/backend cannot accept a byte.
        unsafe { self.data.write(byte) };
    }
}

lazy_static! {
    /// Global handle to COM1. Locked because `_print` writes through it
    /// from any context including interrupt handlers.
    pub(crate) static ref SERIAL1: IrqMutex<SerialPort> = IrqMutex::new(SerialPort::new());
}
