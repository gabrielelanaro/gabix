use crate::drivers;
#[cfg(feature = "pi-sd-transfer")]
use crate::boot::trial as boot_trial;
#[cfg(feature = "pi-sd-transfer")]
use crate::diagnostics::journal as diagnostics;
#[cfg(feature = "pi-sd-transfer")]
use crate::management::service as sd_transfer;
use super::{memory_layout, platform, syscall_hooks as syscall};
use super::network::*;
use super::checks::*;
use gabix_armv7::memory::heap::{self, KernelHeap};

#[global_allocator]
static ALLOCATOR: KernelHeap = KernelHeap::empty();

use gabix_kernel::BootConsole;
use gabix_armv7::{memory, process, task as scheduler};
#[cfg(not(feature = "pi-uart-user"))]
use gabix_armv7::userspace::exec as user;
use gabix_armv7::drivers::serial::pl011::Pl011;
use core::alloc::Layout;
use core::arch::asm;
use core::panic::PanicInfo;
#[cfg(not(feature = "pi-uart-user"))]
use gabix_kernel::device::FrameDevice;
use gabix_kernel::fs::{ext2::Ext2, partition::OffsetBlockDevice};
#[cfg(not(feature = "pi-uart-user"))]
use gabix_kernel::net::dhcp_client::NetworkEvent;
use platform::{PLATFORM, SVC_STACK_TOP, UART_BASE};

pub(super) const BOOT_WATCHDOG_SECONDS: u32 = 15;
const LINUX_PARTITION_TYPE: u8 = 0x83;
pub extern "C" fn start_kernel() {
    #[cfg(feature = "pi-sd-transfer")]
    unsafe {
        boot_trial::begin();
    }
    let mut console = Pl011::new(UART_BASE);
    gabix_kernel::announce_boot(&mut console, PLATFORM);

    #[cfg(any(
        feature = "pi-network-dev",
        feature = "pi-network-pre-timer-probe",
        feature = "pi-network-no-irq-dev"
    ))]
    {
        drivers::watchdog::bcm2835::arm_deadman(BOOT_WATCHDOG_SECONDS);
        write_line(&mut console, b"gabix raspi2b development watchdog armed");
    }

    unsafe {
        initialize_pi_memory(&mut console);
        boot_pi(&mut console);
    }
}

unsafe fn initialize_pi_memory(console: &mut Pl011) {
    if memory::enable_smp() {
        write_line(console, b"gabix raspi2b smp enabled");
    } else {
        write_line(console, b"gabix raspi2b smp unavailable");
    }
    if memory::enable_identity_mapping(memory_layout::MEMORY) {
        write_line(console, b"gabix raspi2b memory mapped");
    }
    heap::init(&ALLOCATOR);
    #[cfg(feature = "pi-sd-transfer")]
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

unsafe fn boot_pi(console: &mut Pl011) {
    #[cfg(not(feature = "pi-uart-user"))]
    let mut disk_user_entry = None;
    let boxed = alloc::boxed::Box::new(40u32);
    let values = alloc::vec![1u32, 1];
    if *boxed + values.iter().sum::<u32>() == 42 {
        write_line(console, b"gabix raspi2b heap allocated");
    }
    #[cfg(feature = "pi-hardware")]
    drivers::watchdog::bcm2835::arm_deadman(BOOT_WATCHDOG_SECONDS);
    if scheduler::boot_checks::task_resumes() {
        // Persistent builds release the boot-test watchdog. Diagnostic
        // builds keep their watchdog armed through device initialization.
        #[cfg(all(feature = "pi-hardware", not(any(
            feature = "pi-network-dev",
            feature = "pi-network-pre-timer-probe",
            feature = "pi-network-no-irq-dev"
        ))))]
        release_boot_test_watchdog();
        write_line(console, b"gabix arm scheduler trace 10 20 11 21 12 22");
        write_line(console, b"gabix arm scheduler tasks finished");
    }
    #[cfg(not(feature = "pi-sd-transfer"))]
    if let Some(mut card) = drivers::mmc::sdhci::SdCard::initialize() {
        if let Some(sector) = card.try_read_sector(1) {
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
            #[cfg(not(feature = "pi-uart-user"))]
            if let Some(image) = gabix_armv7::fs::read_boot_file("/init.elf") {
                disk_user_entry = user::load_elf(&image);
            }
        }
    }
    #[cfg(not(any(
        feature = "pi-network-pre-timer-probe",
        feature = "pi-network-no-irq-dev"
    )))]
    {
        drivers::timer::init();
        #[cfg(feature = "pi-sd-transfer")]
        flush_diagnostics(true);
        verify_timer_preemption(console);
        #[cfg(feature = "pi-sd-transfer")]
        flush_diagnostics(true);
        verify_process_isolation(console);
        #[cfg(feature = "pi-sd-transfer")]
        flush_diagnostics(true);
    }
    #[cfg(feature = "pi-network-dev")]
    // Each isolation case arms its own watchdog before running. Start a
    // full diagnostic budget here for USB setup and Ethernet negotiation.
    drivers::watchdog::bcm2835::arm_deadman(BOOT_WATCHDOG_SECONDS);
    #[cfg(any(not(feature = "pi-uart-user"), feature = "pi-hardware"))]
    initialize_pi_network(console);
    while drivers::timer::ticks() < 2 {
        #[cfg(feature = "pi-network-no-irq-dev")]
        core::hint::spin_loop();
        #[cfg(not(feature = "pi-network-no-irq-dev"))]
        asm!("wfi");
    }
    write_line(console, b"gabix raspi2b timer advanced");
    #[cfg(feature = "pi-uart-user")]
    crate::user_program::uart_upload::serve_uart_uploads_and_ethernet(console);
    #[cfg(not(feature = "pi-uart-user"))]
    if let Some(entry) = disk_user_entry {
        memory::allow_user_section(entry);
        memory::allow_user_section(user::USER_STACK_TOP - 1);
        user::enter(entry, user::USER_STACK_TOP);
    }
}

#[cfg(any(
    feature = "pi-hardware",
    feature = "pi-lifecycle",
    feature = "pi-uart-user"
))]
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

#[cfg(any(
    feature = "pi-hardware",
    feature = "pi-lifecycle",
    feature = "pi-uart-user"
))]
extern "C" fn arm_kernel_after_user() -> ! {
    let mut console = Pl011::new(UART_BASE);
    write_line(&mut console, b"gabix raspi2b userspace exited");
    #[cfg(feature = "pi-uart-user")]
    crate::user_program::uart_upload::serve_uart_uploads_and_ethernet(&mut console);
    #[cfg(not(feature = "pi-uart-user"))]
    let mut next_discover = drivers::timer::ticks();
    #[cfg(not(feature = "pi-uart-user"))]
    unsafe {
        loop {
            let network = &mut *core::ptr::addr_of_mut!(PI_NETWORK);
            let session = &mut *core::ptr::addr_of_mut!(PI_DHCP);
            if let (Some(network), Some(session)) = (network.as_mut(), session.as_mut()) {
                let now = drivers::timer::ticks();
                if !session.is_configured() && now >= next_discover {
                    session.send_discover(network);
                    next_discover = now + AFTER_USER_DISCOVER_INTERVAL_TICKS;
                }
                if let Some(frame) = network.receive() {
                    if matches!(
                        session.handle_frame(network, frame.bytes()),
                        NetworkEvent::Configured
                    ) {
                        write_line(&mut console, b"gabix raspi2b dhcp configured");
                    }
                }
            }
            asm!("wfi");
        }
    }
}

pub unsafe extern "C" fn arm_memory_abort_entry(address: u32, status: u32, saved_status: u32, instruction: u32) -> ! {
    process::handle_memory_abort(address, status, saved_status, instruction != 0, || {
        write_line(&mut Pl011::new(UART_BASE), b"gabix arm unexpected kernel memory abort");
    })
}

#[cfg(feature = "pi-sd-transfer")]
pub(crate) fn confirm_sd_boot(console: &mut Pl011) {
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

pub(crate) fn write_line(console: &mut Pl011, line: &[u8]) {
    #[cfg(feature = "pi-sd-transfer")]
    diagnostics::line(line);
    console.write_line(line);
}

#[alloc_error_handler]
fn allocation_error(_: Layout) -> ! {
    loop {
        core::hint::spin_loop();
    }
}

pub extern "C" fn arm_irq_entry() {
        unsafe {
        drivers::timer::handle_interrupt();
        scheduler::preempt_on_timer();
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
#[cfg(feature = "pi-hardware")]
pub(super) fn release_boot_test_watchdog() {
    // A trial kernel still owes boot confirmation. Refresh its reset deadline
    // instead of cancelling recovery when one individual boot check passes.
    #[cfg(feature = "pi-sd-transfer")]
    if boot_trial::is_active() {
        boot_trial::refresh();
        return;
    }
    drivers::watchdog::bcm2835::stop_deadman();
}

#[cfg(feature = "pi-sd-transfer")]
pub(crate) fn flush_diagnostics(critical: bool) {
    unsafe {
        if let Some(receiver) = (&mut *core::ptr::addr_of_mut!(PI_SD_TRANSFER)).as_mut() {
            receiver.maintenance(critical);
        }
    }
}
