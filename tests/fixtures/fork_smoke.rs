// fork_smoke.elf — exercises sys_fork, sys_write, sys_wait4, sys_exit.
//
// Parent calls sys_fork. Child sees pid=0 and prints "[fork_smoke] child",
// then exits. Parent prints "[fork_smoke] parent", waits for child via
// sys_wait4, then exits. The wrapper script (tests/test_fork_smoke.sh)
// greps serial output for both markers — order doesn't matter, but both
// must appear.
#![no_std]
#![no_main]

#[allow(dead_code)]
mod x86_common;
use x86_common::*;

#[no_mangle]
pub extern "C" fn _start() -> ! {
    let pid = syscall0(SYS_FORK);
    if pid == 0 {
        log(b"[fork_smoke] child\n");
        exit(0);
    } else {
        log(b"[fork_smoke] parent\n");
        let _ = syscall2(SYS_WAIT4, u64::MAX, 0);
        exit(0);
    }
}
