#![no_std]
#![no_main]

#[allow(dead_code)]
mod x86_common;
use x86_common::*;

const KERNEL_POINTER: u64 = 0xffff_ffff_8000_0000;

#[no_mangle]
pub extern "C" fn _start() -> ! {
    let result = syscall3(SYS_WRITE, 1, KERNEL_POINTER, 4);
    if result != u64::MAX {
        exit(10);
    }

    log(b"[invalid-pointer] error returned\n");
    exit(0)
}
