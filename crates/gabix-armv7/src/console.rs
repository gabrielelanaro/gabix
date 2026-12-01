use gabix_kernel::BootConsole;

pub fn write_line(console: &mut impl BootConsole, line: &[u8]) {
    for &byte in line {
        console.write_byte(byte);
    }
    console.write_byte(b'\n');
}
