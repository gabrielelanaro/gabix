//! Byte-stream capabilities for polling serial ports.

pub trait Write {
    fn write(&mut self, bytes: &[u8]);

    /// Wait until the transmitter has finished sending.
    fn flush(&mut self);

    fn write_line(&mut self, line: &[u8]) {
        self.write(line);
        self.write(b"\n");
    }
}

pub trait Read {
    /// Return a queued byte, or None without waiting.
    fn try_read_byte(&mut self) -> Option<u8>;

    fn read_blocking(&mut self) -> u8 {
        loop {
            if let Some(byte) = self.try_read_byte() {
                return byte;
            }
            core::hint::spin_loop();
        }
    }
}
