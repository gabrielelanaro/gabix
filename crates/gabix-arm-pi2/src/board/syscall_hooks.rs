use gabix_armv7::userspace::syscall::{SyscallHooks, UserFrame};

// Managed TCP uses 3 for the listener and 4 for the stream.
pub(crate) const FIRST_FILE_FD: usize = if cfg!(feature = "pi-sd-transfer") {
    5
} else {
    3
};

pub const HOOKS: SyscallHooks = SyscallHooks {
    reset: crate::board::platform::reset,
    exit,
    #[cfg(feature = "pi-sd-transfer")]
    extension: Some(dispatch_extension),
    #[cfg(not(feature = "pi-sd-transfer"))]
    extension: None,
};

unsafe fn exit(_frame: &mut UserFrame) -> u32 {
    #[cfg(any(feature = "pi-hardware", feature = "pi-lifecycle", feature = "pi-uart-user"))]
    {
        #[cfg(feature = "pi-hardware")]
        crate::drivers::watchdog::bcm2835::stop_deadman();
        #[cfg(feature = "pi-sd-transfer")]
        crate::user_program::managed_execution::exited(_frame.argument(0));
        _frame.resume_in_supervisor(crate::board::startup::arm_kernel_after_user_trampoline as *const () as usize as u32);
        0
    }
    #[cfg(not(any(feature = "pi-hardware", feature = "pi-lifecycle", feature = "pi-uart-user")))]
    gabix_armv7::semihosting::exit_qemu()
}

#[cfg(feature = "pi-sd-transfer")]
unsafe fn dispatch_extension(frame: &UserFrame) -> Option<u32> {
    use gabix_armv7::memory;
    use crate::{drivers::gpu::vc4_v3d as v3d, user_program::managed_execution as wifi};

    if let Some(result) = dispatch_socket(frame) {
        return Some(result);
    }
    if frame.number() != 0x4703 || !wifi::running() {
        return None;
    }
    let destination = frame.argument(0);
    let points = frame.argument(3);
    if memory::bootstrap_user_range(destination, v3d::FRAME_BYTES as u32)
        && memory::bootstrap_user_range(points, core::mem::size_of::<v3d::Triangle>() as u32)
    {
        let triangle = (points as *const v3d::Triangle).read_unaligned();
        Some(v3d::triangle(destination as *mut u8, frame.argument(1), frame.argument(2), triangle) as u32)
    } else {
        Some(u32::MAX)
    }
}

#[cfg(feature = "pi-sd-transfer")]
fn dispatch_socket(frame: &UserFrame) -> Option<u32> {
    use crate::{board::socket_hooks as tcp, user_program::managed_execution as wifi};
    use gabix_armv7::drivers::serial::pl011::Pl011;

    if !wifi::running() {
        return None;
    }

    let mut console = Pl011::new(crate::board::platform::UART_BASE);
    let mut discovery_tick = 0;
    tcp::syscall(
        frame.number(),
        frame.argument(0),
        frame.argument(1),
        frame.argument(2),
        |reason| {
            if matches!(reason, tcp::PollReason::Waiting) {
                crate::drivers::watchdog::bcm2835::arm_deadman(10);
                crate::board::startup::flush_diagnostics(false);
            }
            crate::board::network::poll_ethernet_and_reply(&mut console, &mut discovery_tick);
        },
    )
}
