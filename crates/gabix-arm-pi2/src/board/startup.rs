use crate::drivers;
use crate::boot;
pub(super) use crate::boot::WATCHDOG_SECONDS as BOOT_WATCHDOG_SECONDS;
use crate::drivers::mmc::shared_card::SharedCard;
use crate::diagnostics::journal as diagnostics;
use crate::management::service as sd_transfer;
use super::{memory_layout, platform, syscall_hooks as syscall};
use super::network::*;
use super::checks::*;
use gabix_armv7::memory::heap::{self, KernelHeap};
use gabix_kernel::device::BlockDevice;
use gabix_kernel::serial;
use gabix_armv7::{memory, process, task as scheduler};
use gabix_armv7::userspace::exec as user;
use gabix_armv7::drivers::serial::pl011::Pl011;
use core::arch::asm;
use core::panic::PanicInfo;
use gabix_kernel::fs::{ext2::Ext2, partition::OffsetBlockDevice};
use platform::{SVC_STACK_TOP, UART_BASE};

#[global_allocator]
static ALLOCATOR: KernelHeap = KernelHeap::empty();

const LINUX_PARTITION_TYPE: u8 = 0x83;

pub(crate) unsafe fn initialize_pi_memory(console: &mut impl serial::Write) {
    if memory::enable_smp() {
        write_line(console, b"gabix raspi2b smp enabled");
    } else {
        write_line(console, b"gabix raspi2b smp unavailable");
    }
    if memory::enable_identity_mapping(memory_layout::MEMORY) {
        write_line(console, b"gabix raspi2b memory mapped");
    }
    heap::init(&ALLOCATOR);
}

pub(crate) unsafe fn boot_pi(console: &mut (impl serial::Read + serial::Write)) {
    let storage = initialize_sd_service(console);
    let boxed = alloc::boxed::Box::new(40u32);
    let values = alloc::vec![1u32, 1];
    if *boxed + values.iter().sum::<u32>() == 42 {
        write_line(console, b"gabix raspi2b heap allocated");
    }
    drivers::watchdog::bcm2835::arm_deadman(BOOT_WATCHDOG_SECONDS);
    if scheduler::boot_checks::task_resumes() {
        release_boot_test_watchdog();
        write_line(console, b"gabix arm scheduler trace 10 20 11 21 12 22");
        write_line(console, b"gabix arm scheduler tasks finished");
    }
    drivers::timer::init();
    flush_diagnostics(true);
    verify_timer_preemption(console);
    flush_diagnostics(true);
    verify_process_isolation(console);
    flush_diagnostics(true);
    initialize_pi_network(console);
    while drivers::timer::ticks() < 2 {
        asm!("wfi");
    }
    write_line(console, b"gabix raspi2b timer advanced");
    // A configured network device (not a DHCP lease) and a live SD service are required.
    let network_ready = (&*core::ptr::addr_of!(PI_NETWORK)).is_some();
    boot::mark_ready(console, storage.filter(|_| network_ready).as_mut());
    if let Some(image) = gabix_armv7::fs::read_boot_file("/init.elf") {
        let entry = user::load_elf(&image);
        drop(image);
        if let Some(entry) = entry {
            crate::user_program::uart_upload::start_init(console, entry);
        }
        write_line(console, b"gabix invalid /init.elf");
    }
    crate::user_program::uart_upload::serve(console);
}

unsafe fn initialize_sd_service(console: &mut impl serial::Write) -> Option<SharedCard> {
    drivers::watchdog::bcm2835::arm_deadman(BOOT_WATCHDOG_SECONDS);
    let storage = drivers::mmc::sdhci::SdCard::initialize().and_then(|card| {
        let capacity = card.sector_count();
        let mut card = SharedCard::new(card);
        let partition = OffsetBlockDevice::from_primary(card.clone(), LINUX_PARTITION_TYPE, capacity);
        let whole_disk = partition.is_none();
        let root = partition.or_else(|| {
            // Older development cards contain whole-disk ext2, not an MBR.
            let sector = card.read_sector(0).ok()?;
            if sector[510..] == [0x55, 0xaa] {
                return None;
            }
            if card.read_sector(1).is_ok_and(|s| s.starts_with(b"GABIXPI2")) {
                write_line(console, b"gabix raspi2b block read");
            }
            Some(OffsetBlockDevice::new(card.clone(), 0))
        });
        if let Some(root) = root {
            if let Ok(filesystem) = Ext2::mount(root) {
                gabix_armv7::fs::mount(filesystem, syscall::FIRST_FILE_FD);
                if whole_disk && gabix_armv7::fs::read_boot_file("/known-block.bin")
                    .is_some_and(|file| file.starts_with(b"gabix-known-disk-data\n"))
                {
                    write_line(console, b"gabix raspi2b file read");
                }
            }
        }
        PI_SD_TRANSFER = Some(sd_transfer::Receiver::initialize(card.clone())?);
        Some(card)
    });
    release_boot_test_watchdog();
    if storage.is_some() {
        write_line(console, b"gabix SD transfer region ready");
        flush_diagnostics(true);
    } else {
        write_line(console, b"gabix SD transfer unavailable: card or region check failed");
    }
    storage
}

#[unsafe(naked)]
pub(crate) extern "C" fn arm_kernel_after_user_trampoline() -> ! {
    core::arch::naked_asm!(
        "mov r0, #{stack_top}",
        "mov sp, r0",
        "b {after_user}",
        stack_top = const SVC_STACK_TOP,
        after_user = sym arm_kernel_after_user,
    );
}

extern "C" fn arm_kernel_after_user() -> ! {
    let mut console = Pl011::new(UART_BASE);
    write_line(&mut console, b"gabix raspi2b userspace exited");
    crate::user_program::uart_upload::serve(&mut console);
}

#[unsafe(no_mangle)]
unsafe extern "C" fn arm_memory_abort_entry(address: u32, status: u32, saved_status: u32, instruction: u32) -> ! {
    process::handle_memory_abort(address, status, saved_status, instruction != 0, || {
        write_line(&mut Pl011::new(UART_BASE), b"gabix arm unexpected kernel memory abort");
    })
}

pub(crate) fn write_line(console: &mut impl serial::Write, line: &[u8]) {
    diagnostics::line(line);
    console.write_line(line);
}

#[unsafe(no_mangle)]
extern "C" fn arm_irq_entry(interrupted_status: u32) {
    unsafe {
        drivers::timer::handle_interrupt();
        scheduler::preempt_on_timer();
        if interrupted_status & 0x1f == 0x10 && crate::user_program::uart_upload::init_running() {
            // Only interrupt userspace. Kernel network and filesystem borrows have
            // ended here. Nested timer IRQs see supervisor mode and skip service.
            asm!("cpsie i", "isb");
            crate::user_program::uart_upload::poll(&mut Pl011::new(UART_BASE));
            asm!("cpsid i");
        }
    }
}

#[unsafe(no_mangle)]
extern "C" fn arm_svc_entry(frame: *mut gabix_armv7::userspace::syscall::UserFrame) {
    unsafe {
        gabix_armv7::userspace::syscall::dispatch(&mut *frame, &mut Pl011::new(UART_BASE), &syscall::HOOKS);
    }
}

#[panic_handler]
fn panic(_: &PanicInfo) -> ! {
    loop {
        core::hint::spin_loop();
    }
}
pub(super) fn release_boot_test_watchdog() {
    // A trial kernel still owes boot confirmation. Refresh its reset deadline
    // instead of cancelling recovery when one individual boot check passes.
    if boot::pending() {
        drivers::watchdog::bcm2835::arm_deadman(BOOT_WATCHDOG_SECONDS);
        return;
    }
    drivers::watchdog::bcm2835::stop_deadman();
}

pub(crate) fn flush_diagnostics(critical: bool) {
    unsafe {
        if let Some(receiver) = (&mut *core::ptr::addr_of_mut!(PI_SD_TRANSFER)).as_mut() {
            receiver.maintenance(critical);
        }
    }
}
