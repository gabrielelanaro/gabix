use crate::drivers;
#[cfg(feature = "pi-sd-transfer")]
use crate::boot::trial as boot_trial;
use super::startup::{write_line, BOOT_WATCHDOG_SECONDS};
#[cfg(feature = "pi-hardware")]
use super::startup::release_boot_test_watchdog;
use gabix_armv7::{process, task as scheduler, drivers::serial::pl011::Pl011};
pub(super) unsafe fn verify_process_isolation(console: &mut Pl011) {
    #[cfg(feature = "pi-hardware")]
    drivers::watchdog::bcm2835::arm_deadman(BOOT_WATCHDOG_SECONDS);
    if process::isolation_check::verify_isolation(
        0x0010_0000,
        || {
            #[cfg(feature = "pi-hardware")]
            drivers::watchdog::bcm2835::arm_deadman(BOOT_WATCHDOG_SECONDS);
        },
        |line| write_line(console, line),
    ) {
        write_line(console, b"gabix arm isolated userspace processes passed");
        write_line(console, b"gabix arm user faults contained; peer process survived");
        #[cfg(all(feature = "pi-hardware", not(any(feature = "pi-network-dev", feature = "pi-network-pre-timer-probe", feature = "pi-network-no-irq-dev"))))]
        release_boot_test_watchdog();
    } else {
        write_line(console, b"gabix arm process isolation FAILED");
        #[cfg(feature = "pi-sd-transfer")]
        if boot_trial::is_active() {
            drivers::watchdog::bcm2835::reset();
        }
    }
}

/// The physical watchdog resets a stalled test into the installed boot flow.
pub(super) unsafe fn verify_timer_preemption(console: &mut Pl011) {
    #[cfg(feature = "pi-hardware")]
    drivers::watchdog::bcm2835::arm_deadman(BOOT_WATCHDOG_SECONDS);
    if scheduler::boot_checks::timer_preempts_tasks() {
        write_line(console, b"gabix arm timer preempted two non-yielding tasks");
        #[cfg(all(feature = "pi-hardware", not(any(
            feature = "pi-network-dev", feature = "pi-network-pre-timer-probe",
            feature = "pi-network-no-irq-dev"
        ))))]
        release_boot_test_watchdog();
    } else {
        write_line(console, b"gabix arm preemption check failed");
        #[cfg(feature = "pi-sd-transfer")]
        if boot_trial::is_active() {
            drivers::watchdog::bcm2835::reset();
        }
    }
}
