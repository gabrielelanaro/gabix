//! The loader verifies and selects the kernel. A ready kernel acknowledges its SD attempt once.
use crate::drivers::{mmc::shared_card::SharedCard, watchdog::bcm2835 as watchdog};
use gabix_kernel::boot_record::{BootHandoff, HANDOFF_ADDRESS};
use gabix_kernel::serial;
use core::fmt::Write as _;

pub(crate) const WATCHDOG_SECONDS: u32 = 15;

/// `card` is present only when the SD service and network device are ready.
/// No handoff means there is no SD attempt to acknowledge (e.g. UART boot).
pub(crate) fn mark_ready(console: &mut impl serial::Write, card: Option<&mut SharedCard>) {
    if !pending() {
        return;
    }
    let mut bytes = [0; BootHandoff::BYTE_LEN];
    for (i, byte) in bytes.iter_mut().enumerate() {
        *byte = unsafe { core::ptr::read_volatile((HANDOFF_ADDRESS + i) as *const u8) };
    }
    let mut log = serial::Logger::new(console, "kernel");
    let result = BootHandoff::decode(&bytes).ok_or("invalid SD handoff").and_then(|handoff| {
        let card = card.ok_or("storage or network not ready")?;
        let (sector, mut record) = card.boot_record()?;
        if !handoff.confirm_record(sector, &mut record) {
            return Err("handoff does not match the recorded SD attempt");
        }
        log.info(format_args!("Saving SD boot confirmation for slot {}", record.active_copy));
        card.save_boot_record(sector, &record)
    });
    if let Err(reason) = result {
        log.error(format_args!("Stopping before userspace: {reason}"));
        let _ = writeln!(serial::Text(console), "GABIX SD BOOT UNCONFIRMED: {reason}; watchdog will retry");
        console.flush();
        // Do not enter the service loop: its own watchdog refresh would prevent fallback.
        unsafe { core::arch::asm!("cpsid if", options(nostack)) };
        watchdog::arm_deadman(WATCHDOG_SECONDS);
        loop { core::hint::spin_loop(); }
    }
    unsafe { core::ptr::write_volatile(HANDOFF_ADDRESS as *mut u32, 0) };
    watchdog::stop_deadman();
    console.write_line(b"GABIX SD BOOT CONFIRMED");
    console.flush();
}

/// The loader clears the magic before a UART jump. Direct-launch tests start with zeroed RAM.
pub(crate) fn pending() -> bool {
    unsafe { core::ptr::read_volatile(HANDOFF_ADDRESS as *const u32) != 0 }
}
