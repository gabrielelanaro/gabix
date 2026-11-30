#![no_std]
#![no_main]

#[used]
#[link_section = ".user_header"]
static USER_HEADER: [u32; 2] = [0x5849_4247, 0x4100_0020];

const PASS: &[u8] = b"[arm-file-io] PASS\n";
const STDOUT_CHECK: &[u8] = b"[arm-file-io] stdout\n";

#[no_mangle]
pub extern "C" fn _start() -> ! {
    let fd = open(b"/hello.txt\0");
    if fd < 3 {
        fail(10);
    }

    let mut first = [0u8; 5];
    if read(fd, &mut first) != 5 || first != *b"hello" {
        fail(11);
    }

    let mut second = [0u8; 3];
    if read(fd, &mut second) != 3 || second != *b" fr" {
        fail(12);
    }

    let mut third = [0u8; 8];
    if read(fd, &mut third) != 8 || third != *b"om disk\n" {
        fail(13);
    }

    let mut eof = [0u8; 1];
    if read(fd, &mut eof) != 0 {
        fail(14);
    }

    if close(fd) != 0 {
        fail(15);
    }

    let first_fd = open(b"/hello.txt\0");
    let second_fd = open(b"/hello.txt\0");
    if first_fd < 3 || second_fd < 3 || first_fd == second_fd {
        fail(16);
    }

    let mut first_open = [0u8; 4];
    let mut second_open = [0u8; 5];
    if read(first_fd, &mut first_open) != 4 || first_open != *b"hell" {
        fail(17);
    }
    if read(second_fd, &mut second_open) != 5 || second_open != *b"hello" {
        fail(18);
    }
    if close(first_fd) != 0 || close(second_fd) != 0 {
        fail(19);
    }

    let write_fd = open(b"/hello.txt\0");
    if write_fd < 3 || write_file(write_fd, b"HELLO") != 5 {
        fail(20);
    }
    if close(write_fd) != 0 {
        fail(21);
    }

    let verify_fd = open(b"/hello.txt\0");
    let mut updated = [0u8; 5];
    if verify_fd < 3 || read(verify_fd, &mut updated) != 5 || updated != *b"HELLO" {
        fail(22);
    }
    if close(verify_fd) != 0 {
        fail(23);
    }

    let fd = open(b"/hello.txt\0");
    if fd < 3 {
        fail(24);
    }
    if read_raw(fd, 0, 1) != u32::MAX {
        fail(25);
    }
    if close(fd) != 0 {
        fail(26);
    }
    if close(fd) != u32::MAX {
        fail(27);
    }

    let missing = open(b"/missing.txt\0");
    if missing != u32::MAX {
        fail(28);
    }

    if write_stdout(STDOUT_CHECK) != STDOUT_CHECK.len() as u32 {
        fail(29);
    }
    let _ = write_stdout(PASS);
    exit(0)
}

fn open(path: &[u8]) -> u32 {
    syscall3(2, path.as_ptr() as u32, 0, 0)
}

fn read(fd: u32, bytes: &mut [u8]) -> u32 {
    read_raw(fd, bytes.as_mut_ptr() as u32, bytes.len() as u32)
}

fn read_raw(fd: u32, ptr: u32, len: u32) -> u32 {
    syscall3(0, fd, ptr, len)
}

fn write_file(fd: u32, bytes: &[u8]) -> u32 {
    syscall3(1, fd, bytes.as_ptr() as u32, bytes.len() as u32)
}

fn write_stdout(bytes: &[u8]) -> u32 {
    syscall3(1, 1, bytes.as_ptr() as u32, bytes.len() as u32)
}

fn close(fd: u32) -> u32 {
    syscall3(3, fd, 0, 0)
}

fn syscall3(number: u32, arg1: u32, arg2: u32, arg3: u32) -> u32 {
    let result;
    unsafe {
        core::arch::asm!(
            "svc #0",
            inout("r0") arg1 => result,
            in("r1") arg2,
            in("r2") arg3,
            in("r7") number,
        );
    }
    result
}

fn fail(code: u32) -> ! {
    let message = b"[arm-file-io] FAIL\n";
    let _ = write_stdout(message);
    exit(code)
}

fn exit(code: u32) -> ! {
    unsafe {
        core::arch::asm!(
            "svc #0",
            in("r0") code,
            in("r7") 60u32,
            options(noreturn),
        );
    }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    fail(99)
}
