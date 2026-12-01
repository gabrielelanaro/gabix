use core::arch::asm;

/// Exit the emulator through ARM semihosting.
pub fn exit_qemu() -> ! {
    const SYS_EXIT_EXTENDED: u32 = 0x20;
    const APPLICATION_EXIT_REASON: u32 = 0x0002_0026;
    const ARM_SEMIHOSTING_SVC: u32 = 0x123456;
    let block = [APPLICATION_EXIT_REASON, 0];
    unsafe {
        asm!(
            "svc #{semihosting_svc}",
            in("r0") SYS_EXIT_EXTENDED,
            in("r1") block.as_ptr(),
            semihosting_svc = const ARM_SEMIHOSTING_SVC,
        );
        loop {
            asm!("wfi");
        }
    }
}
