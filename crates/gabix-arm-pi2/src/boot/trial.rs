//! Boot confirmation happens when the SD-backed service reaches its UART loop.
use crate::drivers::{watchdog::bcm2835 as reset, mmc::shared_card::SharedCard};
use gabix_kernel::boot_record::{find_partition, BootHandoff, BootRecord, HANDOFF_ADDRESS};
use gabix_kernel::device::{BlockDevice, WritableBlockDevice};
use gabix_kernel::serial;
use core::fmt::Write as _;
const DEVELOPMENT_KERNEL_ADDRESS: usize = 0x0010_0000;
const TRIAL_WATCHDOG_SECONDS: u32 = 15;
// Single-core boot/service state. A failed confirmation keeps the trial active.
static mut TRIAL: Option<(u64, u32)> = None;

/// Consume the RAM handoff once, validate it and match its CRC to this image.
/// Safety: boot-time exclusive access; the handoff and image RAM must be readable.
pub(crate) unsafe fn begin(console: &mut impl serial::Write) {
    let mut bytes = [0u8; BootHandoff::BYTE_LEN];
    for (i, byte) in bytes.iter_mut().enumerate() {
        *byte = core::ptr::read_volatile((HANDOFF_ADDRESS + i) as *const u8);
    }
    // Clear the magic even if validation fails, preventing later reuse.
    core::ptr::write_volatile(HANDOFF_ADDRESS as *mut u32, 0);
    let Some(handoff) = BootHandoff::decode(&bytes) else {
        return;
    };
    // A UART-uploaded kernel may encounter a stale handoff from a reset.
    let image = core::slice::from_raw_parts(
        DEVELOPMENT_KERNEL_ADDRESS as *const u8,
        handoff.image_length(),
    );
    let _ = writeln!(serial::Text(console), "[kernel] Checking SD handoff: {} bytes", image.len());
    console.flush();
    let started = crate::drivers::timer::uptime_millis();
    let attempt = handoff.match_image(image, || reset::arm_deadman(TRIAL_WATCHDOG_SECONDS));
    let elapsed = crate::drivers::timer::uptime_millis() - started;
    let Some(attempt) = attempt else {
        let _ = writeln!(serial::Text(console), "[kernel] SD handoff checksum mismatch after {elapsed} ms");
        console.flush();
        return;
    };
    let _ = writeln!(serial::Text(console), "[kernel] SD handoff verified in {elapsed} ms");
    console.flush();
    TRIAL = Some(attempt);
    reset::arm_deadman(TRIAL_WATCHDOG_SECONDS);
}
pub(crate) fn refresh() {
    if is_active() {
        reset::arm_deadman(TRIAL_WATCHDOG_SECONDS);
    }
}
pub(crate) fn is_active() -> bool {
    unsafe { (*core::ptr::addr_of!(TRIAL)).is_some() }
}
/// Confirm only the attempted copy recorded on the same SD partition.
/// Success requires writing the updated record and reading back identical bytes.
/// With no active trial this is a no-op success. On failure the watchdog remains
/// armed; the write may already have reached SD even if read-back fails.
pub fn confirm(card: &mut SharedCard) -> bool {
    let Some((sector, index)) = (unsafe { *core::ptr::addr_of!(TRIAL) }) else {
        return true;
    };
    let result = (|| {
        let (_, mut record) = read_partition_record(card, Some(sector))?;
        if !record.confirm(index) {
            return None;
        }
        write_partition_record(card, sector, &record)
    })();
    if result.is_some() {
        unsafe {
            TRIAL = None;
        }
        reset::stop_deadman();
        true
    } else {
        false
    }
}

/// The destination for one upload, chosen relative to the last confirmed copy.
pub(crate) struct KernelTarget {
    record_sector: u64,
    image_sector: u64,
    index: usize,
    length: u32,
}

impl KernelTarget {
    pub(crate) fn select(card: &mut SharedCard, length: u32) -> Option<Self> {
        let (record_sector, record) = read_partition_record(card, None)?;
        let (index, offset) = record.inactive_target(length)?;
        Some(Self {
            record_sector,
            image_sector: record_sector + offset,
            index,
            length,
        })
    }

    pub(crate) fn image_sector(&self) -> u64 {
        self.image_sector
    }

    /// Clear the target's descriptor before writing any image bytes.
    pub(crate) fn invalidate(&self, card: &mut SharedCard) -> bool {
        self.persist(card, None)
    }

    /// Mark the verified upload pending for the next boot trial.
    pub fn publish(&self, card: &mut SharedCard, crc: u32) -> bool {
        self.persist(card, Some((self.length, crc)))
    }

    fn persist(&self, card: &mut SharedCard, image: Option<(u32, u32)>) -> bool {
        let Some((start, mut record)) = read_partition_record(card, Some(self.record_sector))
        else {
            return false;
        };
        if !record.set_inactive_image(self.index, image) {
            return false;
        }
        write_partition_record(card, start, &record).is_some()
    }
}

fn read_partition_record(
    card: &mut SharedCard,
    expected_sector: Option<u64>,
) -> Option<(u64, BootRecord)> {
    let mbr = card.read_sector(0).ok()?;
    let (start, count) = find_partition(&mbr, card.sector_count())?;
    if expected_sector.is_some_and(|sector| sector != start) {
        return None;
    }
    let bytes = card.read_sector(start).ok()?;
    Some((start, BootRecord::decode(&bytes, count)?))
}

fn write_partition_record(card: &mut SharedCard, sector: u64, record: &BootRecord) -> Option<()> {
    let bytes = record.encode();
    card.write_sector(sector, &bytes).ok()?;
    (card.read_sector(sector).ok()? == bytes).then_some(())
}
