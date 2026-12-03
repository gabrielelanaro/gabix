use crate::drivers;
use crate::boot;
use super::startup::{release_boot_test_watchdog, write_line, BOOT_WATCHDOG_SECONDS};
use gabix_armv7::{process, task as scheduler};
use gabix_kernel::serial;
pub(super) unsafe fn verify_process_isolation(console: &mut impl serial::Write) {
    drivers::watchdog::bcm2835::arm_deadman(BOOT_WATCHDOG_SECONDS);
    if process::isolation_check::verify_isolation(
        0x0010_0000,
        || drivers::watchdog::bcm2835::arm_deadman(BOOT_WATCHDOG_SECONDS),
        |line| write_line(console, line),
    ) {
        write_line(console, b"gabix arm isolated userspace processes passed");
        write_line(console, b"gabix arm user faults contained; peer process survived");
        release_boot_test_watchdog();
    } else {
        write_line(console, b"gabix arm process isolation FAILED");
        if boot::pending() {
            drivers::watchdog::bcm2835::reset();
        }
    }
}

/// The physical watchdog resets a stalled test into the installed boot flow.
pub(super) unsafe fn verify_timer_preemption(console: &mut impl serial::Write) {
    drivers::watchdog::bcm2835::arm_deadman(BOOT_WATCHDOG_SECONDS);
    if scheduler::boot_checks::timer_preempts_tasks() {
        write_line(console, b"gabix arm timer preempted two non-yielding tasks");
        release_boot_test_watchdog();
    } else {
        write_line(console, b"gabix arm preemption check failed");
        if boot::pending() {
            drivers::watchdog::bcm2835::reset();
        }
    }
}
