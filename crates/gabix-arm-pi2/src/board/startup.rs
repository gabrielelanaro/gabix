use crate::drivers;
#[cfg(not(target_vendor = "qemu"))]
use crate::boot::trial as boot_trial;
#[cfg(not(target_vendor = "qemu"))]
use crate::diagnostics::journal as diagnostics;
#[cfg(not(target_vendor = "qemu"))]
use crate::management::service as sd_transfer;
use super::{memory_layout, platform, syscall_hooks as syscall};
use super::network::*;
use super::checks::*;
use gabix_armv7::memory::heap::{self, KernelHeap};
#[cfg(target_vendor = "qemu")]
use gabix_kernel::device::BlockDevice;
use gabix_kernel::serial;
use gabix_armv7::{memory, process, task as scheduler};
use gabix_armv7::userspace::exec as user;
use gabix_armv7::drivers::serial::pl011::Pl011;
use core::alloc::Layout;
use core::arch::asm;
use core::panic::PanicInfo;
use gabix_kernel::fs::{ext2::Ext2, partition::OffsetBlockDevice};
use platform::{PLATFORM, SVC_STACK_TOP, UART_BASE};

#[global_allocator]
static ALLOCATOR: KernelHeap = KernelHeap::empty();

#[cfg(not(target_vendor = "qemu"))]
pub(super) const BOOT_WATCHDOG_SECONDS: u32 = 15;
const LINUX_PARTITION_TYPE: u8 = 0x83;
pub extern "C" fn start_kernel() {
    let mut console = Pl011::new(UART_BASE);
    #[cfg(not(target_vendor = "qemu"))]
    unsafe {
        boot_trial::begin(&mut console);
    }
    gabix_kernel::announce_boot(&mut console, PLATFORM);

    unsafe {
        initialize_pi_memory(&mut console);
        boot_pi(&mut console);
    }
}

unsafe fn initialize_pi_memory(console: &mut impl serial::Write) {
    if memory::enable_smp() {
        write_line(console, b"gabix raspi2b smp enabled");
    } else {
        write_line(console, b"gabix raspi2b smp unavailable");
    }
    if memory::enable_identity_mapping(memory_layout::MEMORY) {
        write_line(console, b"gabix raspi2b memory mapped");
    }
    heap::init(&ALLOCATOR);
    #[cfg(not(target_vendor = "qemu"))]
    {
        drivers::watchdog::bcm2835::arm_deadman(BOOT_WATCHDOG_SECONDS);
        let receiver = drivers::mmc::sdhci::SdCard::initialize().and_then(|card| {
            let capacity = card.sector_count();
            let card = drivers::mmc::shared_card::SharedCard::new(card);
            if let Some(root) = OffsetBlockDevice::from_primary(card.clone(), LINUX_PARTITION_TYPE, capacity) {
                if let Ok(filesystem) = Ext2::mount(root) {
                    gabix_armv7::fs::mount(filesystem, syscall::FIRST_FILE_FD);
                }
            }
            sd_transfer::Receiver::initialize(card)
        });
        let ready = receiver.is_some();
        PI_SD_TRANSFER = receiver;
        release_boot_test_watchdog();
        if ready {
            write_line(console, b"gabix SD transfer region ready");
            flush_diagnostics(true);
        } else {
            write_line(console, b"gabix SD transfer unavailable: card or region check failed");
        }
    }
}

unsafe fn boot_pi(console: &mut (impl serial::Read + serial::Write)) {
    let boxed = alloc::boxed::Box::new(40u32);
    let values = alloc::vec![1u32, 1];
    if *boxed + values.iter().sum::<u32>() == 42 {
        write_line(console, b"gabix raspi2b heap allocated");
    }
    #[cfg(not(target_vendor = "qemu"))]
    drivers::watchdog::bcm2835::arm_deadman(BOOT_WATCHDOG_SECONDS);
    if scheduler::boot_checks::task_resumes() {
        #[cfg(not(target_vendor = "qemu"))]
        release_boot_test_watchdog();
        write_line(console, b"gabix arm scheduler trace 10 20 11 21 12 22");
        write_line(console, b"gabix arm scheduler tasks finished");
    }
    #[cfg(target_vendor = "qemu")]
    if let Some(mut card) = drivers::mmc::sdhci::SdCard::initialize() {
        if let Ok(sector) = card.read_sector(1) {
            if sector.starts_with(b"GABIXPI2") {
                write_line(console, b"gabix raspi2b block read");
            }
        }
        // Keep the legacy whole-disk ext2 image fallback for QEMU and older
        // development cards. The owned adapter keeps the card alive in VFS.
        let root_start = gabix_kernel::fs::partition::mbr_partition_start(&mut card, LINUX_PARTITION_TYPE)
            .unwrap_or(0);
        let root = OffsetBlockDevice::new(card, root_start);
        if let Ok(filesystem) = Ext2::mount(root) {
            gabix_armv7::fs::mount(filesystem, syscall::FIRST_FILE_FD);
            if let Some(file) = gabix_armv7::fs::read_boot_file("/known-block.bin") {
                if file.starts_with(b"gabix-known-disk-data\n") {
                    write_line(console, b"gabix raspi2b file read");
                }
            }
        }
    }
    drivers::timer::init();
    #[cfg(not(target_vendor = "qemu"))]
    flush_diagnostics(true);
    verify_timer_preemption(console);
    #[cfg(not(target_vendor = "qemu"))]
    flush_diagnostics(true);
    verify_process_isolation(console);
    #[cfg(not(target_vendor = "qemu"))]
    flush_diagnostics(true);
    initialize_pi_network(console);
    while drivers::timer::ticks() < 2 {
        asm!("wfi");
    }
    write_line(console, b"gabix raspi2b timer advanced");
    #[cfg(not(target_vendor = "qemu"))]
    confirm_sd_boot(console);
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

pub unsafe extern "C" fn arm_memory_abort_entry(address: u32, status: u32, saved_status: u32, instruction: u32) -> ! {
    process::handle_memory_abort(address, status, saved_status, instruction != 0, || {
        write_line(&mut Pl011::new(UART_BASE), b"gabix arm unexpected kernel memory abort");
    })
}

#[cfg(not(target_vendor = "qemu"))]
pub(crate) fn confirm_sd_boot(console: &mut impl serial::Write) {
    if !boot_trial::is_active() {
        return;
    }
    unsafe {
        // Confirmation requires a configured device object, not a DHCP lease or
        // a successful round trip to the host. Keep that distinction explicit.
        let network_ready = (&*core::ptr::addr_of!(PI_NETWORK)).is_some();
        if network_ready {
            if let Some(receiver) = (&mut *core::ptr::addr_of_mut!(PI_SD_TRANSFER)).as_mut() {
                if receiver.confirm_boot() {
                    write_line(console, b"GABIX SD BOOT CONFIRMED");
                    return;
                }
            }
        }
    }
    write_line(console, b"GABIX SD BOOT UNCONFIRMED; watchdog will retry");
}

pub(crate) fn write_line(console: &mut impl serial::Write, line: &[u8]) {
    #[cfg(not(target_vendor = "qemu"))]
    diagnostics::line(line);
    console.write_line(line);
}

#[alloc_error_handler]
fn allocation_error(_: Layout) -> ! {
    loop {
        core::hint::spin_loop();
    }
}

pub extern "C" fn arm_irq_entry(interrupted_status: u32) {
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

pub extern "C" fn arm_svc_entry(frame: *mut gabix_armv7::userspace::syscall::UserFrame) {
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
#[cfg(not(target_vendor = "qemu"))]
pub(super) fn release_boot_test_watchdog() {
    // A trial kernel still owes boot confirmation. Refresh its reset deadline
    // instead of cancelling recovery when one individual boot check passes.
    #[cfg(not(target_vendor = "qemu"))]
    if boot_trial::is_active() {
        boot_trial::refresh();
        return;
    }
    drivers::watchdog::bcm2835::stop_deadman();
}

#[cfg(not(target_vendor = "qemu"))]
pub(crate) fn flush_diagnostics(critical: bool) {
    unsafe {
        if let Some(receiver) = (&mut *core::ptr::addr_of_mut!(PI_SD_TRANSFER)).as_mut() {
            receiver.maintenance(critical);
        }
    }
}
