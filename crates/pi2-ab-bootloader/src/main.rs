#![no_std]
#![no_main]
//! Execution starts at `_start` in `start.S`, which sets up the stack, clears
//! `.bss`, and calls `start_bootloader` below.

use core::arch::asm;
use core::convert::Infallible;
use core::fmt;
use core::panic::PanicInfo;
use gabix_arm_pi2::drivers::{mmc::sdhci, serial as pi_serial, watchdog::bcm2835 as reset};
use gabix_kernel::boot_record::{
    find_partition, update_crc, BootHandoff, BootRecord, KernelCopy, HANDOFF_ADDRESS,
};
use gabix_kernel::device::{BlockDevice, BlockError, WritableBlockDevice};
use gabix_kernel::loader_protocol::{
    UploadEvent, UploadFailure, UploadReceiver, KERNEL_LOAD_CAPACITY_BYTES,
};
use gabix_kernel::serial::{self, Logger};

core::arch::global_asm!(include_str!("start.S"));

#[no_mangle]
extern "C" fn start_bootloader() -> ! {
    const UART_PINS: pi_serial::UartPins = pi_serial::UartPins::Gpio14And15;
    const UART_SETTINGS: pi_serial::UartSettings = pi_serial::UartSettings {
        baud_rate: 115_200,
        format: pi_serial::UartFormat::EightNOne,
    };
    // The bootloader exclusively owns the GPIO route and UART during setup.
    let mut console = unsafe { pi_serial::setup_uart(UART_PINS, UART_SETTINGS) }
        .expect("invalid bootloader UART settings");
    {
        let mut log = Logger::new(&mut console, "bootloader");
        log.info(format_args!("UART set up successfully"));
        let Err(error) = boot_from_sd(&mut log);
        log.error(format_args!(
            "SD boot failed: {error}; watchdog stopped, entering UART recovery"
        ));
    }
    serve_uart(&mut console)
}

fn boot_from_sd(log: &mut Logger<'_, impl serial::Write>) -> Result<Infallible, BootError> {
    log.info(format_args!("Booting from SD"));
    let mut watchdog = SdBootWatchdog::arm();
    log.info(format_args!(
        "SD boot watchdog armed for {BOOT_WATCHDOG_SECONDS}s"
    ));
    let mut card = unsafe { sdhci::SdCard::initialize() }.ok_or(BootError::CardInit)?;
    let mut record = load_kernel_boot_record(&mut card)?;
    log.info(format_args!(
        "Boot record: confirmed slot {}, previously attempted mask {:#04b}",
        record.record.active_copy, record.record.attempted_mask
    ));
    let (first, fallback) = record.boot_order().ok_or(BootError::CopiesExhausted)?;

    record.save_attempt(&mut card, first)?;
    log.info(format_args!("Trying SD kernel slot {}", first.index));
    let Err(error) = load_kernel(&mut card, first, &mut watchdog, log)
        .and_then(|kernel| start_kernel(kernel, &mut watchdog, log));
    log.error(format_args!("Slot {}: {error}", first.index));

    let fallback = fallback.ok_or(error)?;
    record.save_attempt(&mut card, fallback)?;
    log.info(format_args!(
        "Trying fallback SD kernel slot {}",
        fallback.index
    ));
    let kernel = load_kernel(&mut card, fallback, &mut watchdog, log)?;
    start_kernel(kernel, &mut watchdog, log)
}

fn load_kernel_boot_record(card: &mut sdhci::SdCard) -> Result<SdBootRecord, BootError> {
    let mbr = card.read_sector(0).map_err(BootError::MbrRead)?;
    let (sector, size) = find_partition(&mbr, card.sector_count()).ok_or(BootError::Partition)?;
    let bytes = card.read_sector(sector).map_err(BootError::RecordRead)?;
    let record = BootRecord::decode(&bytes, size).ok_or(BootError::RecordInvalid)?;
    Ok(SdBootRecord { sector, record })
}

struct SdBootRecord {
    sector: u64,
    record: BootRecord,
}

#[derive(Clone, Copy)]
struct KernelSlot {
    record_sector: u64,
    index: usize,
    copy: KernelCopy,
}

impl SdBootRecord {
    fn boot_order(&self) -> Option<(KernelSlot, Option<KernelSlot>)> {
        let (first, fallback) = self.record.boot_order()?;
        let slot = |index: usize| KernelSlot {
            record_sector: self.sector,
            index,
            copy: self.record.copies[index],
        };
        Some((slot(first), fallback.map(slot)))
    }

    // Persist only the slot we are about to load. After a reset it must be skipped.
    fn save_attempt(
        &mut self,
        card: &mut sdhci::SdCard,
        slot: KernelSlot,
    ) -> Result<(), BootError> {
        self.record.mark_attempt(slot.index);
        let bytes = self.record.encode();
        card.write_sector(self.sector, &bytes)
            .map_err(BootError::RecordWrite)?;
        if card
            .read_sector(self.sector)
            .map_err(BootError::RecordRead)?
            != bytes
        {
            return Err(BootError::RecordMismatch);
        }
        Ok(())
    }
}

struct VerifiedKernel(KernelSlot);

const KERNEL_LOAD_ADDRESS: usize = 0x0010_0000;

fn load_kernel(
    card: &mut impl BlockDevice,
    slot: KernelSlot,
    watchdog: &mut SdBootWatchdog,
    log: &mut Logger<'_, impl serial::Write>,
) -> Result<VerifiedKernel, BootError> {
    if slot.copy.image_bytes > KERNEL_LOAD_CAPACITY_BYTES {
        return Err(BootError::ImageTooLarge);
    }
    // The loader reserves KERNEL_LOAD_CAPACITY_BYTES bytes at KERNEL_LOAD_ADDRESS for this image.
    let started = timer_low();
    let destination = unsafe {
        core::slice::from_raw_parts_mut(KERNEL_LOAD_ADDRESS as *mut u8, slot.copy.image_bytes as usize)
    };
    copy_kernel_to_ram(card, slot, destination, watchdog, log)?;
    // Complete ordinary RAM stores before reading back the bytes we'll execute.
    unsafe { asm!("dsb sy", options(nostack, preserves_flags)) };
    let check_started = timer_low();
    let mut crc = !0;
    for chunk in destination.chunks(16 * 1024) {
        watchdog.refresh();
        crc = update_crc(crc, chunk);
    }
    let actual = !crc;
    log.info(format_args!("SD load + RAM verification: {} bytes in {} us (RAM CRC {} us)",
        destination.len(), timer_low().wrapping_sub(started), timer_low().wrapping_sub(check_started)));
    let expected = slot.copy.image_crc32;
    if actual != expected {
        return Err(BootError::ImageChecksum { expected, actual });
    }
    log.info(format_args!("SD kernel verified"));
    Ok(VerifiedKernel(slot))
}

/// Copy exactly the image bytes, excluding padding in the last sector.
fn copy_kernel_to_ram(
    card: &mut impl BlockDevice,
    slot: KernelSlot,
    destination: &mut [u8],
    watchdog: &mut SdBootWatchdog,
    log: &mut Logger<'_, impl serial::Write>,
) -> Result<(), BootError> {
    const SECTOR_BYTES: u32 = 512;
    const PROGRESS_BYTES: u32 = 256 * 1024;
    const WATCHDOG_REFRESH_BYTES: u32 = 32 * SECTOR_BYTES;
    let size = slot.copy.image_bytes;
    let start = slot.record_sector + slot.copy.offset_sectors;
    log.info(format_args!(
        "Loading {size} bytes from slot {} (first sector {start})",
        slot.index
    ));
    let started = timer_low();
    let mut read_us = 0u64;
    let mut copy_us = 0u64;
    for offset in (0..size).step_by(SECTOR_BYTES as usize) {
        if offset % WATCHDOG_REFRESH_BYTES == 0 {
            watchdog.refresh();
        }
        let lba = start + u64::from(offset / SECTOR_BYTES);
        if offset == 0 {
            log.info(format_args!("Reading first kernel sector {lba}"));
        }
        let before_read = timer_low();
        let sector = card
            .read_sector(lba)
            .map_err(|error| BootError::ImageRead { lba, error })?;
        read_us += u64::from(timer_low().wrapping_sub(before_read));
        if offset == 0 {
            log.info(format_args!(
                "First kernel sector read; copying to RAM"
            ));
        }
        let count = (size - offset).min(SECTOR_BYTES) as usize;
        let image_bytes = &sector[..count];
        let before_copy = timer_low();
        destination[offset as usize..][..count].copy_from_slice(image_bytes);
        copy_us += u64::from(timer_low().wrapping_sub(before_copy));
        let copied = offset + count as u32;
        if offset == 0 || copied.is_multiple_of(PROGRESS_BYTES) || copied == size {
            log.info(format_args!("Copied {copied}/{size} kernel bytes"));
        }
    }
    let total_us = timer_low().wrapping_sub(started);
    log.info(format_args!(
        "SD copy: {size} bytes in {total_us} us (read {read_us} us, copy {copy_us} us)"
    ));
    Ok(())
}

fn start_kernel(
    VerifiedKernel(slot): VerifiedKernel,
    watchdog: &mut SdBootWatchdog,
    log: &mut Logger<'_, impl serial::Write>,
) -> Result<Infallible, BootError> {
    log.info(format_args!(
        "Writing kernel handoff for slot {}",
        slot.index
    ));
    let handoff = BootHandoff::encode(slot.record_sector, slot.index as u32, slot.copy);
    for (offset, byte) in handoff.into_iter().enumerate() {
        unsafe { core::ptr::write_volatile((HANDOFF_ADDRESS + offset) as *mut u8, byte) };
    }
    watchdog.refresh();
    log.info(format_args!(
        "Jumping to SD kernel at {KERNEL_LOAD_ADDRESS:#010x}"
    ));
    call_development_kernel();
    clear_boot_handoff();
    Err(BootError::KernelReturned)
}

const BOOT_WATCHDOG_SECONDS: u32 = 15;
struct SdBootWatchdog;

impl SdBootWatchdog {
    fn arm() -> Self {
        reset::arm_deadman(BOOT_WATCHDOG_SECONDS);
        Self
    }

    fn refresh(&mut self) {
        reset::arm_deadman(BOOT_WATCHDOG_SECONDS);
    }
}

// A successful jump never leaves the scope. Any failure returning to UART does.
impl Drop for SdBootWatchdog {
    fn drop(&mut self) {
        reset::stop_deadman();
        clear_boot_handoff();
    }
}

enum BootError {
    CardInit,
    MbrRead(BlockError),
    Partition,
    RecordRead(BlockError),
    RecordInvalid,
    RecordWrite(BlockError),
    RecordMismatch,
    CopiesExhausted,
    ImageTooLarge,
    ImageRead { lba: u64, error: BlockError },
    ImageChecksum { expected: u32, actual: u32 },
    KernelReturned,
}

impl fmt::Display for BootError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::CardInit => "card initialization failed",
            Self::MbrRead(error) => return write!(f, "cannot read MBR: {error:?}"),
            Self::Partition => "kernel partition missing or invalid",
            Self::RecordRead(error) => return write!(f, "cannot read boot record: {error:?}"),
            Self::RecordInvalid => "invalid boot record",
            Self::RecordWrite(error) => return write!(f, "cannot persist slot attempt: {error:?}"),
            Self::RecordMismatch => "slot attempt read-back mismatch",
            Self::CopiesExhausted => "no bootable kernel slots remain",
            Self::ImageTooLarge => "kernel exceeds executable-size limit",
            Self::ImageRead { lba, error } => {
                return write!(f, "cannot read kernel sector {lba}: {error:?}")
            }
            Self::ImageChecksum { expected, actual } => {
                return write!(
                    f,
                    "kernel CRC mismatch: expected {expected:#010x}, got {actual:#010x}"
                )
            }
            Self::KernelReturned => "kernel unexpectedly returned",
        })
    }
}

fn serve_uart(uart: &mut (impl serial::Read + serial::Write)) -> ! {
    const UPLOAD_TIMEOUT_MICROSECONDS: u32 = 5_000_000;
    let mut receiver = UploadReceiver::new();
    uart.write(b"GABIX LOADER READY\r\n");
    loop {
        let byte = if receiver.is_receiving_payload() {
            match read_with_timeout(uart, UPLOAD_TIMEOUT_MICROSECONDS) {
                Some(byte) => byte,
                None => {
                    handle_event(uart, receiver.timeout());
                    continue;
                }
            }
        } else {
            uart.read_blocking()
        };

        handle_event(uart, receiver.push(byte));
    }
}

fn handle_event(uart: &mut impl serial::Write, event: UploadEvent) {
    match event {
        UploadEvent::Waiting => {}
        UploadEvent::Payload { offset, byte } => write_kernel_byte(offset, byte),
        UploadEvent::Complete { offset, byte, .. } => {
            write_kernel_byte(offset, byte);
            uart.write(b"UPLOAD CRC OK\r\n");
            uart.write(b"UPLOAD OK\r\n");
            uart.write(b"HANDOFF ADDRESS ");
            write_hex32(uart, KERNEL_LOAD_ADDRESS as u32);
            uart.write(b"\r\nHANDOFF LENGTH ");
            write_hex32(uart, offset + 1);
            uart.write(b"\r\nHANDOFF FIRST WORD ");
            write_hex32(uart, unsafe { read32(KERNEL_LOAD_ADDRESS) });
            uart.write(b"\r\nHANDOFF SCTLR ");
            write_hex32(uart, read_sctlr());
            uart.write(b"\r\nHANDOFF CPSR ");
            write_hex32(uart, read_cpsr());
            uart.write(b"\r\nHANDOFF BRANCH\r\n");
            uart.flush();
            clear_boot_handoff();
            call_development_kernel();
            uart.write(b"\r\nHANDOFF RETURNED\r\n");
            uart.write(b"GABIX LOADER READY\r\n");
            uart.flush();
        }
        UploadEvent::Failed { reason } => {
            match reason {
                UploadFailure::InvalidHeader => uart.write(b"UPLOAD HEADER FAILED\r\n"),
                UploadFailure::CrcMismatch => uart.write(b"UPLOAD CRC FAILED\r\n"),
                UploadFailure::Timeout => uart.write(b"UPLOAD TIMEOUT\r\n"),
            }
            uart.write(b"UPLOAD FAILED\r\n");
            uart.write(b"GABIX LOADER READY\r\n");
        }
    }
}

fn clear_boot_handoff() {
    unsafe {
        core::ptr::write_volatile(gabix_kernel::boot_record::HANDOFF_ADDRESS as *mut u32, 0);
    }
}

// The upload decoder or decoded boot record must bound offset before this call.
// This raw store performs no independent destination-range check.
fn write_kernel_byte(offset: u32, byte: u8) {
    unsafe {
        core::ptr::write_volatile((KERNEL_LOAD_ADDRESS + offset as usize) as *mut u8, byte);
    }
}

fn call_development_kernel() {
    unsafe {
        asm!(
            // RAM was written with D-cache off. Synchronize instruction fetch
            // on both SD and UART paths, including a re-upload to the same address.
            "dsb sy",
            "mcr p15, 0, {zero}, c7, c5, 0",
            "dsb sy",
            "isb",
            "blx {entry}",
            zero = in(reg) 0u32,
            entry = in(reg) KERNEL_LOAD_ADDRESS,
            clobber_abi("C"),
        );
    }
}

fn read_sctlr() -> u32 {
    let value: u32;
    unsafe {
        asm!(
            "mrc p15, 0, {value}, c1, c0, 0",
            value = out(reg) value,
            options(nostack, preserves_flags)
        );
    }
    value
}

fn read_cpsr() -> u32 {
    let value: u32;
    unsafe {
        asm!(
            "mrs {value}, cpsr",
            value = out(reg) value,
            options(nostack, preserves_flags)
        );
    }
    value
}

// The Pi system timer sets the upload deadline. A queued byte wins at the deadline.
fn read_with_timeout(uart: &mut impl serial::Read, timeout_microseconds: u32) -> Option<u8> {
    let started = timer_low();
    loop {
        if let Some(byte) = uart.poll_byte() {
            return Some(byte);
        }
        if timer_low().wrapping_sub(started) >= timeout_microseconds {
            return None;
        }
        core::hint::spin_loop();
    }
}

fn write_hex32(uart: &mut impl serial::Write, value: u32) {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    uart.write(b"0x");
    for shift in (0..8).rev() {
        uart.write(&[HEX[((value >> (shift * 4)) & 0xf) as usize]]);
    }
}

fn timer_low() -> u32 {
    const SYSTEM_TIMER_LOW: usize = 0x3f00_3004;
    unsafe { read32(SYSTEM_TIMER_LOW) }
}

unsafe fn read32(address: usize) -> u32 {
    core::ptr::read_volatile(address as *const u32)
}

// The loader uses fixed buffers. Reject heap allocations.
struct NoHeap;
unsafe impl core::alloc::GlobalAlloc for NoHeap {
    unsafe fn alloc(&self, _: core::alloc::Layout) -> *mut u8 {
        core::ptr::null_mut()
    }
    unsafe fn dealloc(&self, _: *mut u8, _: core::alloc::Layout) {}
}
#[global_allocator]
static NO_HEAP: NoHeap = NoHeap;

#[panic_handler]
fn panic(_: &PanicInfo) -> ! {
    loop {
        core::hint::spin_loop();
    }
}
