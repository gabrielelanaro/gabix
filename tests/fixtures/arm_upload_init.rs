#![no_std]
#![no_main]

#[no_mangle]
pub extern "C" fn _start() -> ! {
    let message = b"disk init still running\n";
    unsafe {
        // Keep init in user mode while the host submits another ELF.
        core::arch::asm!("2: subs {count}, {count}, #1", "bne 2b",
            count = inout(reg) 500_000_000u32 => _, options(nostack));
        core::arch::asm!("svc #0", inout("r0") 1u32 => _, in("r1") message.as_ptr(),
            in("r2") message.len(), in("r7") 1u32);
        core::arch::asm!("svc #0", in("r0") 0u32, in("r7") 60u32, options(noreturn));
    }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    loop {}
}
