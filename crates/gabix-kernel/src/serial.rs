//! Byte-stream capabilities for polling serial ports.

use core::fmt;

pub trait Write {
    fn write(&mut self, bytes: &[u8]);

    /// Wait until the transmitter has finished sending.
    fn flush(&mut self);

    fn write_line(&mut self, line: &[u8]) {
        self.write(line);
        self.write(b"\n");
    }
}

/// Format text without allocation; translate LF line endings to UART CRLF.
pub struct Text<'a, W: Write + ?Sized>(pub &'a mut W);

impl<W: Write + ?Sized> fmt::Write for Text<'_, W> {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        let mut lines = text.split('\n');
        if let Some(first) = lines.next() {
            self.0.write(first.as_bytes());
        }
        for line in lines {
            self.0.write(b"\r\n");
            self.0.write(line.as_bytes());
        }
        Ok(())
    }
}

pub trait Read {
    /// Return a queued byte, or None without waiting.
    fn poll_byte(&mut self) -> Option<u8>;

    fn read_blocking(&mut self) -> u8 {
        loop {
            if let Some(byte) = self.poll_byte() {
                return byte;
            }
            core::hint::spin_loop();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Text, Write};
    use alloc::vec::Vec;
    use core::fmt::Write as _;

    #[derive(Default)]
    struct Buffer(Vec<u8>);

    impl Write for Buffer {
        fn write(&mut self, bytes: &[u8]) { self.0.extend_from_slice(bytes); }
        fn flush(&mut self) {}
    }

    #[test]
    fn formatted_text_is_utf8_with_crlf_lines() {
        let mut buffer = Buffer::default();
        writeln!(Text(&mut buffer), "slot {}\ncafé", 1).unwrap();
        assert_eq!(buffer.0, "slot 1\r\ncafé\r\n".as_bytes());
    }

    #[test]
    fn raw_serial_bytes_are_unchanged() {
        let mut buffer = Buffer::default();
        buffer.write(b"\0\n\xff");
        assert_eq!(buffer.0, b"\0\n\xff");
    }
}
