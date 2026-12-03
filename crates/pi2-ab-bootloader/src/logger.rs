use core::fmt::{self, Write as _};
use gabix_kernel::serial;

pub(super) struct Logger<'a, W: serial::Write> {
    output: &'a mut W,
}

impl<'a, W: serial::Write> Logger<'a, W> {
    pub(super) fn new(output: &'a mut W) -> Self {
        Self { output }
    }

    pub(super) fn info(&mut self, message: fmt::Arguments<'_>) {
        self.line("INFO", message);
    }

    pub(super) fn error(&mut self, message: fmt::Arguments<'_>) {
        self.line("ERROR", message);
    }

    fn line(&mut self, level: &str, message: fmt::Arguments<'_>) {
        let _ = writeln!(serial::Text(&mut *self.output), "[bootloader] {level} {message}");
        // A checkpoint must leave the UART before the next operation can hang or reset.
        self.output.flush();
    }
}
