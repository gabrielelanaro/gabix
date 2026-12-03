#![no_std]
#![no_main]

use gabix_armv7::boot::BootLayout;
use gabix_armv7::memory::heap::KernelHeap;
use gabix_arm_pi2::drivers::{mmc::sdhci, serial as pi_serial, watchdog::bcm2835 as reset};
use gabix_armv7::drivers::serial::pl011::Pl011;
use gabix_kernel::device::{BlockDevice, WritableBlockDevice};
use gabix_kernel::serial::{self, Write};

#[global_allocator]
static ALLOCATOR: KernelHeap = KernelHeap::empty();

#[unsafe(no_mangle)]
static ARM_BOOT_LAYOUT: BootLayout = BootLayout {
    supervisor_stack_top: 0x0800_0000,
    irq_stack_top: 0x07ff_0000,
    fault_uart_base: pi_serial::UART_BASE,
};
fn hex(console: &mut impl serial::Write, value: u32) {
    for shift in (0..8).rev() {
        console.write(&[b"0123456789abcdef"[((value >> (shift * 4)) & 15) as usize]]);
    }
    console.write(b" ");
}
#[unsafe(no_mangle)]
extern "C" fn start_kernel() {
    let settings = pi_serial::UartSettings { baud_rate: 115_200, format: pi_serial::UartFormat::EightNOne };
    let mut console = unsafe { pi_serial::setup_uart(pi_serial::UartPins::Gpio14And15, settings) }
        .expect("invalid Pi SD-check UART settings");
    reset::arm_deadman(15);
    console.write_line(b"SD check: initialize");
    if let Some(mut card) = unsafe { sdhci::SdCard::initialize() } {
        console.write_line(b"SD check: sector count (high then low words)",
        );
        hex(&mut console, (card.sector_count() >> 32) as u32);
        hex(&mut console, card.sector_count() as u32);
        console.write_line(b"");
        if card.read_sector(card.sector_count() - 1).is_ok() {
            console.write_line(b"SD check: final sector readable");
        }
        console.write_line(b"SD check: initialized; reading MBR");
        if let Ok(sector) = card.read_sector(0) {
            console.write_line(b"SD check: MBR read; partition type/start/count",
            );
            for entry in sector[446..510].chunks_exact(16) {
                hex(&mut console, entry[4] as u32);
                hex(
                    &mut console,
                    u32::from_le_bytes(entry[8..12].try_into().unwrap()),
                );
                hex(
                    &mut console,
                    u32::from_le_bytes(entry[12..16].try_into().unwrap()),
                );
                console.write_line(b"");
            }
            // This opt-in names the recovery image whose empty pre-partition
            // gap was checked against the saved original image. Never infer
            // that an arbitrary unpartitioned sector is disposable.
            let expected_partitions: [u8; 64] = [
                0, 0, 1, 128, 12, 3, 224, 255, 0, 64, 0, 0, 0, 0, 16, 0, 0, 3, 224, 255, 131, 3,
                224, 255, 0, 64, 16, 0, 0, 64, 58, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
                0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
            ];
            let mode = option_env!("GABIX_SD_CHECK_WRITE");
            // The installed layout reserves its first MiB for metadata. Sector
            // 1024 is unused by the boot record (sector 0), both kernel extents
            // (starting at 2048), and the log journal (starting at 133120).
            const MANAGED_START: u64 = 4_882_432;
            const MANAGED_SECTORS: u64 = 262_144;
            const SCRATCH_OFFSET_SECTORS: u64 = 1024;
            const FIRST_KERNEL_OFFSET_SECTORS: u64 = 2048;
            // Third 16-byte MBR entry, relative to the partition-table slice.
            const KERNEL_ENTRY: usize = 2 * 16;
            const ENTRY_TYPE: usize = 4;
            const ENTRY_START: usize = 8;
            const ENTRY_SIZE: usize = 12;
            let managed = mode == Some("managed-layout-scratch");
            let mut expected = expected_partitions;
            if managed {
                expected[KERNEL_ENTRY + ENTRY_TYPE] = gabix_kernel::boot_record::PARTITION_TYPE;
                expected[KERNEL_ENTRY + ENTRY_START..KERNEL_ENTRY + ENTRY_START + 4]
                    .copy_from_slice(&(MANAGED_START as u32).to_le_bytes());
                expected[KERNEL_ENTRY + ENTRY_SIZE..KERNEL_ENTRY + ENTRY_SIZE + 4]
                    .copy_from_slice(&(MANAGED_SECTORS as u32).to_le_bytes());
            }
            if mode != Some("recovery-image-gap") && !managed {
                console.write_line(b"SD check: read-only; write opt-in absent");
            } else if sector[440..444] != [0x8d, 0x2d, 0x1b, 0x41]
                || sector[446..510] != expected
                || sector[510..] != [0x55, 0xaa]
            {
                console.write_line(b"SD check: unexpected card; no writes");
            } else {
                let lba = if managed {
                    let bytes = card.read_sector(MANAGED_START).unwrap();
                    let record =
                        gabix_kernel::boot_record::BootRecord::decode(&bytes, MANAGED_SECTORS)
                            .unwrap();
                    // The on-disk pending slot uses all ones when no trial is pending.
                    assert_eq!(record.pending_copy, u32::MAX);
                    assert!(record
                        .copies
                        .iter()
                        .all(|copy| copy.offset_sectors >= FIRST_KERNEL_OFFSET_SECTORS));
                    assert!(MANAGED_START + MANAGED_SECTORS <= card.sector_count());
                    MANAGED_START + SCRATCH_OFFSET_SECTORS
                } else {
                    8192
                };
                let original = card.read_sector(lba).unwrap();
                let before = card.read_sector(lba - 1).unwrap();
                let after = card.read_sector(lba + 1).unwrap();
                assert!(original == [0; 512] && before == [0; 512] && after == [0; 512]);
                let mut pattern = [0; 512];
                for (i, byte) in pattern.iter_mut().enumerate() {
                    *byte = (i as u8).wrapping_mul(37).wrapping_add(11);
                }
                let written = card.write_sector(lba, &pattern);
                match written {
                    Ok(()) => console.write_line(b"SD check: write completed"),
                    Err(e) => {
                        console.write_line(b"SD check: write error");
                        hex(
                            &mut console,
                            match e {
                                gabix_kernel::device::BlockError::Controller(v)
                                | gabix_kernel::device::BlockError::Card(v) => v,
                                _ => 0,
                            },
                        );
                    }
                }
                let matches = card.read_sector(lba) == Ok(pattern);
                let restored = card.write_sector(lba, &original).is_ok()
                    && card.read_sector(lba) == Ok(original);
                let guards = card.read_sector(lba - 1) == Ok(before)
                    && card.read_sector(lba + 1) == Ok(after);
                if written.is_ok() && matches && restored && guards {
                    console.write_line(b"SD check: PASS write/read/restore/neighbors");
                } else {
                    console.write_line(b"SD check: FAIL");
                }
            }
        } else {
            console.write_line(b"SD check: read failed");
        }
    } else {
        console.write_line(b"SD check: initialization failed");
    }
    drain_uart();
    reset::reset();
}
#[unsafe(no_mangle)]
extern "C" fn arm_irq_entry(_: u32) -> ! { reset::reset() }
#[unsafe(no_mangle)]
extern "C" fn arm_svc_entry(_: *mut gabix_armv7::userspace::syscall::UserFrame) -> ! { reset::reset() }
#[unsafe(no_mangle)]
extern "C" fn arm_memory_abort_entry(_: u32, _: u32, _: u32, _: u32) -> ! { reset::reset() }
#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    let mut console = Pl011::new(pi_serial::UART_BASE);
    console.write_line(b"SD check: FAIL (precondition or exception)");
    drain_uart();
    reset::reset()
}

fn drain_uart() {
    // Wait until the final result has left the UART before resetting the board.
    unsafe { while core::ptr::read_volatile(0x3f20_1018 as *const u32) & (1 << 3) != 0 {} }
}
