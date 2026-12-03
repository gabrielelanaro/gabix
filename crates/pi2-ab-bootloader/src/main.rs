#![no_std]
#![no_main]
//! Execution starts at `_start` in `start.S`, which sets up the stack, clears
//! `.bss`, and calls `start_bootloader` below.

use core::arch::asm;
use core::convert::Infallible;
use core::panic::PanicInfo;
use gabix_arm_pi2::{
    board::early_console,
    drivers::{mmc::sdhci, watchdog::bcm2835 as reset},
};
use gabix_armv7::drivers::serial::pl011::Pl011;
use gabix_kernel::boot_record::{find_partition, update_crc, BootHandoff, BootRecord, HANDOFF_ADDRESS};
use gabix_kernel::device::WritableBlockDevice;
use gabix_kernel::serial;
use gabix_kernel::loader_protocol::{UploadEvent, UploadFailure, UploadReceiver, MAX_KERNEL_SIZE};

core::arch::global_asm!(include_str!("start.S"));

#[no_mangle]
extern "C" fn start_bootloader() -> ! {
    let mut console = setup_uart();
    let Err(error) = boot_from_sd(&mut console);
    report_boot_error(&mut console, error);
    serve_uart(&mut console)
}

fn setup_uart() -> impl serial::Read + serial::Write {
    unsafe { early_console::initialize() };
    Pl011::new(early_console::UART_BASE)
}

// Read/validate the partition and boot record, then try its selected copies.
// Record I/O failure returns to UART immediately; an image read/CRC failure
// advances to the next copy. Confirmation is done later by the running kernel.
fn boot_from_sd(uart: &mut impl serial::Write) -> Result<Infallible, BootError> {
    const BOOT_WATCHDOG_SECONDS: u32 = 15;
    const SD_SECTOR_BYTES: u32 = 512;
    const WATCHDOG_REFRESH_BYTES: u32 = 32 * SD_SECTOR_BYTES;
    uart.write(b"GABIX BOOT FROM SD\r\n");
    reset::arm_deadman(BOOT_WATCHDOG_SECONDS);
    let outcome = (|| unsafe {
        let mut card = sdhci::SdCard::initialize().ok_or(BootError::CardInit)?;
        let mbr = card.try_read_sector(0).ok_or(BootError::MbrRead)?;
        let (partition_start, partition_sectors) = find_partition(&mbr, card.sector_count()).ok_or(BootError::Partition)?;
        let bytes = card.try_read_sector(partition_start).ok_or(BootError::RecordRead)?;
        let mut record = BootRecord::decode(&bytes, partition_sectors).ok_or(BootError::RecordInvalid)?;
        while let Some((index, selected)) = record.next_attempt() {
            // Persist the attempt before loading or executing anything. If the
            // watchdog resets us, the next boot skips this unconfirmed copy.
            let bytes = record.encode();
            card.write_sector(partition_start, &bytes).map_err(|_| BootError::RecordWrite)?;
            if card.try_read_sector(partition_start).ok_or(BootError::RecordRead)? != bytes {
                return Err(BootError::RecordMismatch);
            }
            uart.write(b"GABIX SD TRY ");
            write_hex32(uart, index);
            uart.write(b"\r\n");
            if selected.image_bytes > MAX_KERNEL_SIZE {
                continue;
            }
            let start = partition_start + selected.offset_sectors;
            // Stream sectors straight into the kernel destination. A bad CRC
            // leaves those bytes in RAM, but execution is allowed only on a match.
            let loaded = (|| {
                let mut crc = !0; // CRC32 initial state; complement after the final byte.
                for offset in (0..selected.image_bytes).step_by(SD_SECTOR_BYTES as usize) {
                    if offset % WATCHDOG_REFRESH_BYTES == 0 {
                        reset::arm_deadman(BOOT_WATCHDOG_SECONDS);
                    }
                    let sector = card.try_read_sector(start + offset as u64 / SD_SECTOR_BYTES as u64)?;
                    let count = (selected.image_bytes - offset).min(SD_SECTOR_BYTES) as usize;
                    crc = update_crc(crc, &sector[..count]);
                    for (i, &byte) in sector[..count].iter().enumerate() {
                        write_kernel_byte(offset + i as u32, byte);
                    }
                }
                (!crc == selected.image_crc32).then_some(())
            })();
            if loaded.is_none() {
                uart.write(b"GABIX SD COPY INVALID\r\n");
                continue;
            }
            let handoff = BootHandoff::encode(partition_start, index, selected);
            for (offset, byte) in handoff.into_iter().enumerate() {
                core::ptr::write_volatile((HANDOFF_ADDRESS + offset) as *mut u8, byte);
            }
            uart.write(b"GABIX SD KERNEL VERIFIED\r\n");
            uart.flush();
            // Discard cached instructions before branching to the verified image.
            let zero = 0u32;
            asm!("dsb sy", "mcr p15, 0, {zero}, c7, c5, 0", "isb", zero = in(reg) zero);
            reset::arm_deadman(BOOT_WATCHDOG_SECONDS);
            call_development_kernel();
            // Returning is treated as failure. This path assumes the callee
            // preserved the loader's stack/mapping environment on return.
            clear_boot_handoff();
        }
        Err(BootError::CopiesExhausted)
    })();
    reset::stop_deadman();
    clear_boot_handoff();
    outcome
}

enum BootError {
    CardInit,
    MbrRead,
    Partition,
    RecordRead,
    RecordInvalid,
    RecordWrite,
    RecordMismatch,
    CopiesExhausted,
}

fn report_boot_error(console: &mut impl serial::Write, error: BootError) {
    console.write(b"GABIX SD BOOT FAILED: ");
    console.write(match error {
        BootError::CardInit => b"card initialization failed",
        BootError::MbrRead => b"cannot read MBR",
        BootError::Partition => b"kernel partition missing or invalid",
        BootError::RecordRead => b"cannot read boot record",
        BootError::RecordInvalid => b"invalid boot record",
        BootError::RecordWrite => b"cannot persist slot attempt",
        BootError::RecordMismatch => b"slot attempt read-back mismatch",
        BootError::CopiesExhausted => b"no bootable kernel slots remain",
    });
    console.write(b"\r\n");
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

const DEVELOPMENT_KERNEL_ADDRESS: usize = 0x0010_0000;

fn handle_event(uart: &mut impl serial::Write, event: UploadEvent) {
    match event {
        UploadEvent::Waiting => {}
        UploadEvent::Payload { offset, byte } => write_kernel_byte(offset, byte),
        UploadEvent::Complete { offset, byte, .. } => {
            write_kernel_byte(offset, byte);
            uart.write(b"UPLOAD CRC OK\r\n");
            uart.write(b"UPLOAD OK\r\n");
            uart.write(b"HANDOFF ADDRESS ");
            write_hex32(uart, DEVELOPMENT_KERNEL_ADDRESS as u32);
            uart.write(b"\r\nHANDOFF LENGTH ");
            write_hex32(uart, offset + 1);
            uart.write(b"\r\nHANDOFF FIRST WORD ");
            write_hex32(uart, unsafe { read32(DEVELOPMENT_KERNEL_ADDRESS) });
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
        core::ptr::write_volatile(
            (DEVELOPMENT_KERNEL_ADDRESS + offset as usize) as *mut u8,
            byte,
        );
    }
}

fn call_development_kernel() {
    unsafe {
        asm!(
            "blx {entry}",
            entry = in(reg) DEVELOPMENT_KERNEL_ADDRESS,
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
        if let Some(byte) = uart.try_read_byte() {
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
