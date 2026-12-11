#![no_std]
#![no_main]

#[allow(dead_code)]
mod x86_common;
use x86_common::*;

const CLOCK_MONOTONIC: u64 = 1;

#[repr(C)]
#[derive(Clone, Copy, Eq, PartialEq)]
struct Timespec {
    seconds: i64,
    nanoseconds: i64,
}

#[no_mangle]
pub extern "C" fn _start() -> ! {
    let started = now();
    let mut current = started;
    while current == started {
        current = now();
    }
    log(b"[timer] monotonic time advanced\n");
    exit(0)
}

fn now() -> Timespec {
    let mut value = Timespec {
        seconds: 0,
        nanoseconds: 0,
    };
    if syscall2(
        SYS_CLOCK_GETTIME,
        CLOCK_MONOTONIC,
        &mut value as *mut _ as u64,
    ) != 0
    {
        exit(10);
    }
    value
}
