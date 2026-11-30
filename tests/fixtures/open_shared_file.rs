#![no_std]
#![no_main]

const EXPECTED_STDOUT: &[u8] = b"[open-test] stdout remains console\n";

#[no_mangle]
pub extern "C" fn _start() -> ! {
    let first = syscall1(2, b"/hello.txt\0".as_ptr() as u64);
    let second = syscall1(2, b"/hello.txt\0".as_ptr() as u64);
    if first < 3 || second < 3 || first == second {
        exit(10);
    }

    // Two opens share the cached inode while keeping separate cursors.
    if syscall3(1, second, b"W".as_ptr() as u64, 1) != 1 {
        exit(11);
    }
    let mut first_byte = [0u8; 1];
    if syscall3(0, first, first_byte.as_mut_ptr() as u64, 1) != 1 || first_byte != *b"W" {
        exit(12);
    }
    let mut second_byte = [0u8; 1];
    if syscall3(0, second, second_byte.as_mut_ptr() as u64, 1) != 1 || second_byte != *b"e" {
        exit(13);
    }

    let socket = syscall3(41, 2, 2, 0);
    if socket < 3 || socket == u64::MAX || socket == first || socket == second {
        exit(14);
    }

    if syscall3(
        1,
        1,
        EXPECTED_STDOUT.as_ptr() as u64,
        EXPECTED_STDOUT.len() as u64,
    ) != EXPECTED_STDOUT.len() as u64
    {
        exit(15);
    }
    exit(0)
}

fn syscall1(number: u64, arg1: u64) -> u64 {
    syscall3(number, arg1, 0, 0)
}

fn syscall3(number: u64, arg1: u64, arg2: u64, arg3: u64) -> u64 {
    let result;
    unsafe {
        core::arch::asm!(
            "syscall",
            in("rax") number,
            in("rdi") arg1,
            in("rsi") arg2,
            in("rdx") arg3,
            lateout("rax") result,
            lateout("rcx") _,
            lateout("r11") _,
        );
    }
    result
}

fn exit(code: u64) -> ! {
    unsafe {
        core::arch::asm!(
            "syscall",
            in("rax") 60,
            in("rdi") code,
            options(noreturn),
        );
    }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    exit(99)
}
