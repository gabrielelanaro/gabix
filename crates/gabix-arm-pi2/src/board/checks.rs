#[cfg(not(target_vendor = "qemu"))]
use crate::drivers;
#[cfg(not(target_vendor = "qemu"))]
use crate::boot::trial as boot_trial;
use super::startup::write_line;
#[cfg(not(target_vendor = "qemu"))]
use super::startup::{release_boot_test_watchdog, BOOT_WATCHDOG_SECONDS};
use gabix_armv7::{process, task as scheduler};
use gabix_kernel::serial;
pub(super) unsafe fn verify_process_isolation(console: &mut impl serial::Write) {
    #[cfg(not(target_vendor = "qemu"))]
    drivers::watchdog::bcm2835::arm_deadman(BOOT_WATCHDOG_SECONDS);
    if process::isolation_check::verify_isolation(
        0x0010_0000,
        || {
            #[cfg(not(target_vendor = "qemu"))]
            drivers::watchdog::bcm2835::arm_deadman(BOOT_WATCHDOG_SECONDS);
        },
        |line| write_line(console, line),
    ) {
        write_line(console, b"gabix arm isolated userspace processes passed");
        write_line(console, b"gabix arm user faults contained; peer process survived");
        #[cfg(not(target_vendor = "qemu"))]
        release_boot_test_watchdog();
    } else {
        write_line(console, b"gabix arm process isolation FAILED");
        #[cfg(not(target_vendor = "qemu"))]
        if boot_trial::is_active() {
            drivers::watchdog::bcm2835::reset();
        }
    }
}

/// The physical watchdog resets a stalled test into the installed boot flow.
pub(super) unsafe fn verify_timer_preemption(console: &mut impl serial::Write) {
    #[cfg(not(target_vendor = "qemu"))]
    drivers::watchdog::bcm2835::arm_deadman(BOOT_WATCHDOG_SECONDS);
    if scheduler::boot_checks::timer_preempts_tasks() {
        write_line(console, b"gabix arm timer preempted two non-yielding tasks");
        #[cfg(not(target_vendor = "qemu"))]
        release_boot_test_watchdog();
    } else {
        write_line(console, b"gabix arm preemption check failed");
        #[cfg(not(target_vendor = "qemu"))]
        if boot_trial::is_active() {
            drivers::watchdog::bcm2835::reset();
        }
    }
}
