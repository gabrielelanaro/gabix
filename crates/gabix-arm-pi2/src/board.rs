extern crate alloc;

#[cfg(feature = "pi-ram-probes")]
mod ram_probe;
mod platform;
mod drivers;
#[cfg(feature = "pi-sd-transfer")]
mod sd_transfer;
#[cfg(feature = "pi-sd-transfer")]
mod sd_install;
#[cfg(feature = "pi-sd-transfer")]
mod diagnostics;
#[cfg(feature = "pi-sd-transfer")]
mod management_auth;
#[cfg(feature = "pi-sd-transfer")]
mod boot_trial;
#[cfg(feature = "pi-sd-transfer")]
static mut PI_SD_TRANSFER: Option<sd_transfer::Receiver> = None;
mod syscall;
#[cfg(feature = "pi-uart-user")]
mod user_upload;

mod memory_layout;

use gabix_armv7::allocator::IrqLockedHeap;

#[global_allocator]
static ALLOCATOR: IrqLockedHeap = IrqLockedHeap::empty();

use gabix_armv7::{console, memory, network, process, scheduler, user};
use gabix_armv7::drivers::serial::pl011::Pl011;
use core::alloc::Layout;
use core::arch::asm;
use core::panic::PanicInfo;
use gabix_kernel::device::FrameDevice;
use gabix_kernel::fs::{ext2::Ext2, partition::OffsetBlockDevice};
use network::{DhcpSession, NetworkEvent};
use platform::{GPIO_BASE, IRQ_STACK_TOP, PLATFORM, SEMIHOSTING, SVC_STACK_TOP, UART_BASE};

// Fixed transaction ID used by the boot diagnostics on both platforms.
const BOOT_DHCP_TRANSACTION_ID: u32 = 0x4741_4258;
const BOOT_WATCHDOG_SECONDS: u32 = 15;
const USB_HUB_DEVICE_CLASS: u8 = 9;
#[cfg(feature = "pi-sd-transfer")]
const SUPPORTED_WIFI_USB_ID: (u16, u16) = (0x0bda, 0x8176);
#[cfg(feature = "pi-hardware")]
const ETHERNET_SETTLE_MICROS: u32 = 5_000_000;
// Pi timer ticks are 10 ms. These windows start when device setup completes.
#[cfg(feature = "pi-hardware")]
const BOOT_NETWORK_WINDOW_TICKS: u64 = 2_000;
#[cfg(not(feature = "pi-hardware"))]
const BOOT_NETWORK_WINDOW_TICKS: u64 = 200;
#[cfg(feature = "pi-network-pre-timer-probe")]
const PRE_TIMER_DISCOVER_COUNT: usize = 16;
const LINUX_PARTITION_TYPE: u8 = 0x83;
#[cfg(not(feature = "pi-uart-user"))]
const AFTER_USER_DISCOVER_INTERVAL_TICKS: u64 = 500;

#[cfg(any(feature = "pi-hardware", feature = "pi-lifecycle", feature = "pi-uart-user"))]
static mut PI_NETWORK: Option<drivers::net::usb_adapters::UsbEthernet> = None;
#[cfg(any(feature = "pi-hardware", feature = "pi-lifecycle", feature = "pi-uart-user"))]
static mut PI_DHCP: Option<DhcpSession> = None;

gabix_armv7::entry_point!(
    start_kernel,
    include_str!("../../gabix-armv7/src/boot.S"),
    UART_BASE, GPIO_BASE, SVC_STACK_TOP, IRQ_STACK_TOP, SEMIHOSTING,
    arm_irq_entry, arm_svc_entry, arm_memory_abort_entry
);

fn write_line(console: &mut Pl011, line: &[u8]) {
    #[cfg(feature = "pi-sd-transfer")]
    diagnostics::line(line);
    console::write_line(console, line);
}

extern "C" fn start_kernel() {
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
    ALLOCATOR.init();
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
    if scheduler::task_resumes() {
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
    user_upload::serve_uart_uploads_and_ethernet(console);
    #[cfg(not(feature = "pi-uart-user"))]
    if let Some(entry) = disk_user_entry {
        memory::allow_user_section(entry);
        memory::allow_user_section(user::USER_STACK_TOP - 1);
        user::enter(entry, user::USER_STACK_TOP);
    }
}

#[cfg(any(not(feature = "pi-uart-user"), feature = "pi-hardware"))]
unsafe fn initialize_pi_network(console: &mut Pl011) {
    if let Some(mut usb) = drivers::usb::dwc2::Dwc2::initialize() {
        if let Some(device) = usb.enumerate_root() {
            write_line(console, b"gabix raspi2b usb enumerated");
            let network_device = if device.device_class == USB_HUB_DEVICE_CLASS {
                #[cfg(feature = "pi-sd-transfer")]
                {
                    let mut wireless = None;
                    let mut wired = None;
                    let _ = usb.visit_hub_children(device, |_, child| {
                        if (child.vendor_id, child.product_id) == SUPPORTED_WIFI_USB_ID {
                            wireless = Some(child);
                        } else if drivers::net::lan9512::is_lan9512(child.vendor_id, child.product_id) {
                            wired = Some(child);
                        }
                        true
                    });
                    // Prefer Wi-Fi when discovered; enumeration errors are ignored
                    // here, and already discovered devices remain candidates.
                    wireless.or(wired)
                }
                #[cfg(not(feature = "pi-sd-transfer"))]
                usb.enumerate_hub_child(device)
            } else {
                Some(device)
            };
            if let Some(network) = network_device
                .and_then(|device| drivers::net::usb_adapters::UsbEthernet::configure(usb, device))
            {
                write_line(console, b"gabix raspi2b usb network configured");
                start_pi_network(console, network);
            } else {
                write_line(console, b"gabix ethernet device configuration FAILED");
            }
        } else {
            write_line(console, b"gabix USB root enumeration FAILED");
        }
    } else {
        write_line(console, b"gabix USB host initialization FAILED");
    }
}

#[cfg(any(not(feature = "pi-uart-user"), feature = "pi-hardware"))]
unsafe fn start_pi_network(console: &mut Pl011, mut network: drivers::net::usb_adapters::UsbEthernet) {
    #[cfg(feature = "pi-hardware")]
    if !network.is_wifi() {
        match network.link_up() {
            Some(true) => write_line(console, b"gabix raspi2b ethernet link up"),
            Some(false) => write_line(console, b"gabix raspi2b ethernet link down"),
            None => write_line(console, b"gabix raspi2b ethernet link unknown"),
        }
        write_line(console, b"gabix raspi2b waiting for ethernet link");
        drivers::timer::delay_us(ETHERNET_SETTLE_MICROS);
        match network.link_up() {
            Some(true) => write_line(console, b"gabix raspi2b ethernet link up"),
            Some(false) => write_line(console, b"gabix raspi2b ethernet link down"),
            None => write_line(console, b"gabix raspi2b ethernet link unknown"),
        }
    }
    #[cfg(feature = "pi-network-pre-timer-probe")]
    {
        let session = DhcpSession::new(network.mac_address(), BOOT_DHCP_TRANSACTION_ID);
        let mut transmitted = 0usize;
        for _ in 0..PRE_TIMER_DISCOVER_COUNT {
            if session.send_discover(&mut network) {
                transmitted += 1;
            }
        }
        if transmitted == PRE_TIMER_DISCOVER_COUNT {
            write_line(console, b"gabix raspi2b pre-timer dhcp tx 16");
        } else {
            write_line(console, b"gabix raspi2b pre-timer dhcp tx incomplete");
        }
        loop {
            core::hint::spin_loop();
        }
    }
    let session = poll_pi_boot_network(console, &mut network);
    #[cfg(any(feature = "pi-hardware", feature = "pi-lifecycle", feature = "pi-uart-user"))]
    {
        PI_NETWORK = Some(network);
        PI_DHCP = Some(session);
    }
    #[cfg(not(any(feature = "pi-hardware", feature = "pi-lifecycle", feature = "pi-uart-user")))]
    let _ = session;
}

#[cfg(any(not(feature = "pi-uart-user"), feature = "pi-hardware"))]
unsafe fn poll_pi_boot_network(console: &mut Pl011, network: &mut drivers::net::usb_adapters::UsbEthernet) -> DhcpSession {
    // Initial network work is bounded by the timer window below. The
    // persistent service keeps the session even if DHCP is unfinished.
    let mut session = DhcpSession::new(network.mac_address(), BOOT_DHCP_TRANSACTION_ID);
    #[cfg(not(feature = "pi-sd-transfer"))]
    let mut next_discover = drivers::timer::ticks();
    #[cfg(all(feature = "pi-hardware", not(feature = "pi-sd-transfer")))]
    let mut discover_count = 0usize;
    let deadline = drivers::timer::ticks() + BOOT_NETWORK_WINDOW_TICKS;
    while drivers::timer::ticks() < deadline {
        #[cfg(not(feature = "pi-sd-transfer"))]
        let now = drivers::timer::ticks();
        #[cfg(feature = "pi-sd-transfer")]
        {
            let link = network.link_up() != Some(false);
            session.poll(network, drivers::timer::uptime_millis()/1000, link);
            session.poll_discovery(network, drivers::timer::uptime_millis());
            record_network_progress(&session.status());
            boot_trial::refresh();
            flush_diagnostics(false);
        }
        #[cfg(not(feature = "pi-sd-transfer"))]
        if !session.is_configured() && now >= next_discover {
            write_line(console, b"gabix raspi2b dhcp discover");
            if session.send_discover(network) {
                write_line(console, b"gabix raspi2b dhcp tx ok");
            } else {
                write_line(console, b"gabix raspi2b dhcp tx failed");
            }
            #[cfg(feature = "pi-hardware")]
            {
                discover_count += 1;
            }
            #[cfg(feature = "pi-sd-transfer")]
            boot_trial::refresh();
            next_discover = now + 100;
        }
        #[cfg(all(feature = "pi-hardware", not(feature = "pi-sd-transfer")))]
        let poll_receive = discover_count >= 2;
        #[cfg(feature = "pi-sd-transfer")]
        let poll_receive = true;
        #[cfg(not(feature = "pi-hardware"))]
        let poll_receive = true;
        if poll_receive {
            if let Some(frame) = network.receive() {
                match session.handle_frame(network, frame.bytes()) {
                    NetworkEvent::Configured => {
                        write_line(console, b"gabix raspi2b dhcp configured");
                        #[cfg(any(feature = "pi-network-dev", feature = "pi-network-no-irq-dev"))]
                        drivers::watchdog::bcm2835::arm_deadman(BOOT_WATCHDOG_SECONDS);
                        #[cfg(feature = "pi-uart-user")]
                        break;
                    }
                    NetworkEvent::ReplyTransmitted(true) => {
                        write_line(console, b"gabix raspi2b network reply tx ok");
                    }
                    NetworkEvent::ReplyTransmitted(false) => {
                        write_line(console, b"gabix raspi2b network reply tx failed");
                    }
                    NetworkEvent::None => {}
                }
            }
        }
        #[cfg(feature = "pi-network-no-irq-dev")]
        core::hint::spin_loop();
        #[cfg(feature = "pi-sd-transfer")]
        if let Some(event) = network.take_wifi_event() {
            diagnostics::event(format_args!("wifi {event:?}"));
        }
        #[cfg(not(feature = "pi-network-no-irq-dev"))]
        asm!("wfi");
    }
    session
}

/// Service DHCP and at most one received frame from the UART service's idle loop.
/// The caller must exclusively own the global network/session/receiver objects;
/// this function is synchronous and must never run from an IRQ or another task.
/// Device polling and SD writes can delay the caller beyond its polling interval.
#[cfg(feature = "pi-uart-user")]
pub fn poll_ethernet_and_reply(console: &mut Pl011, _next_dhcp_discover_tick: &mut u64) {
    unsafe {
        let network = &mut *core::ptr::addr_of_mut!(PI_NETWORK);
        let session = &mut *core::ptr::addr_of_mut!(PI_DHCP);
        if let (Some(network), Some(session)) = (network.as_mut(), session.as_mut()) {
            #[cfg(not(feature = "pi-sd-transfer"))]
            let current_tick = drivers::timer::ticks();
            #[cfg(feature = "pi-sd-transfer")]
            {
                let now = drivers::timer::uptime_millis();
                if now >= NEXT_LINK_CHECK_MILLIS {
                    let link = match network.link_up() {
                        Some(true) => LINK_UP,
                        Some(false) => LINK_DOWN,
                        None => LINK_UNKNOWN,
                    };
                    if link != LINK_STATUS {
                        diagnostics::event(format_args!(
                            "network link {}",
                            match link {
                                LINK_UP => "up",
                                LINK_DOWN => "down",
                                _ => "unknown",
                            }
                        ));
                        if LINK_STATUS != LINK_UNKNOWN {
                            session.restart("link changed");
                        }
                        LINK_STATUS = link;
                        flush_diagnostics(true);
                    }
                    NEXT_LINK_CHECK_MILLIS = now + LINK_CHECK_INTERVAL_MILLIS;
                }
                // An unknown link still permits DHCP attempts. Only a known-down
                // link pauses them; DHCP consumes seconds rather than milliseconds.
                session.poll(network, now / 1000, LINK_STATUS != LINK_DOWN);
                session.poll_discovery(network, now);
                let status = session.status();
                record_network_progress(&status);
                if let Some(receiver) = (&mut *core::ptr::addr_of_mut!(PI_SD_TRANSFER)).as_mut() {
                    receiver.network_status(&status, LINK_STATUS);
                }
            }
            #[cfg(not(feature = "pi-sd-transfer"))]
            if !session.is_configured() && current_tick >= *_next_dhcp_discover_tick {
                session.send_discover(network);
                *_next_dhcp_discover_tick = current_tick + DHCP_DISCOVER_INTERVAL_TICKS;
            }
            #[cfg(feature = "pi-sd-transfer")]
            user_upload::tcp::flush(network, session.address());
            // Give the update/management protocol first access to this frame.
            // A handled request returns immediately, postponing Wi-Fi event logging
            // until a later call. Other frames go through DHCP/ARP/echo handling.
            if let Some(frame) = network.receive() {
                #[cfg(feature = "pi-sd-transfer")]
                user_upload::tcp::receive(session.address(), network.mac_address(), frame.bytes());
                #[cfg(feature = "pi-sd-transfer")]
                if let Some(receiver) = (&mut *core::ptr::addr_of_mut!(PI_SD_TRANSFER)).as_mut() {
                    if sd_transfer::handle_frame(session, network, frame.bytes(), receiver) {
                        return;
                    }
                }
                if matches!(
                    session.handle_frame(network, frame.bytes()),
                    NetworkEvent::Configured
                ) {
                    write_line(console, b"gabix raspi2b dhcp configured");
                }
            }
            #[cfg(feature = "pi-sd-transfer")]
            if let Some(event) = network.take_wifi_event() {
                if matches!(event, drivers::net::wifi_station::Event::State(drivers::net::wifi_station::State::Online)) {
                    session.restart("wifi associated");
                }
                diagnostics::event(format_args!("wifi {event:?}"));
            }
        }
    }
}

#[cfg(any(
    feature = "pi-hardware",
    feature = "pi-lifecycle",
    feature = "pi-uart-user"
))]
#[unsafe(naked)]
extern "C" fn arm_kernel_after_user_trampoline() -> ! {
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
    user_upload::serve_uart_uploads_and_ethernet(&mut console);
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

#[alloc_error_handler]
fn allocation_error(_: Layout) -> ! {
    loop {
        core::hint::spin_loop();
    }
}

unsafe fn verify_process_isolation(console: &mut Pl011) {
    #[cfg(feature = "pi-hardware")]
    drivers::watchdog::bcm2835::arm_deadman(BOOT_WATCHDOG_SECONDS);
    if process::verify_isolation(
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

unsafe extern "C" fn arm_memory_abort_entry(address: u32, status: u32, saved_status: u32, instruction: u32) -> ! {
    process::handle_memory_abort(address, status, saved_status, instruction != 0, || {
        write_line(&mut Pl011::new(UART_BASE), b"gabix arm unexpected kernel memory abort");
    })
}

/// The physical watchdog resets a stalled test into the installed boot flow.
unsafe fn verify_timer_preemption(console: &mut Pl011) {
    #[cfg(feature = "pi-hardware")]
    drivers::watchdog::bcm2835::arm_deadman(BOOT_WATCHDOG_SECONDS);
    if scheduler::timer_preempts_tasks() {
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

extern "C" fn arm_irq_entry() {
        unsafe {
        drivers::timer::handle_interrupt();
        scheduler::preempt_on_timer();
    }
}

extern "C" fn arm_svc_entry(frame: *mut gabix_armv7::syscall::UserFrame) {
    unsafe {
        gabix_armv7::syscall::dispatch(&mut *frame, &mut Pl011::new(UART_BASE), &syscall::HOOKS);
    }
}

#[panic_handler]
fn panic(_: &PanicInfo) -> ! {
    loop {
        core::hint::spin_loop();
    }
}

#[cfg(feature = "pi-hardware")]
fn release_boot_test_watchdog() {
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
pub fn confirm_sd_boot(console: &mut Pl011) {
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

#[cfg(feature = "pi-sd-transfer")]
pub fn flush_diagnostics(critical: bool) {
    unsafe {
        if let Some(receiver) = (&mut *core::ptr::addr_of_mut!(PI_SD_TRANSFER)).as_mut() {
            receiver.maintenance(critical);
        }
    }
}
#[cfg(feature = "pi-sd-transfer")]
// Numeric values are also exposed by the management status packet.
const LINK_UNKNOWN: u32 = 0;
#[cfg(feature = "pi-sd-transfer")]
const LINK_DOWN: u32 = 1;
#[cfg(feature = "pi-sd-transfer")]
const LINK_UP: u32 = 2;
#[cfg(feature = "pi-sd-transfer")]
const LINK_CHECK_INTERVAL_MILLIS: u64 = 2000;
#[cfg(all(feature = "pi-uart-user", not(feature = "pi-sd-transfer")))]
const DHCP_DISCOVER_INTERVAL_TICKS: u64 = 100; // One second at the Pi timer's 100 Hz.
#[cfg(feature = "pi-sd-transfer")]
static mut LINK_STATUS: u32 = LINK_UNKNOWN;
#[cfg(feature = "pi-sd-transfer")]
static mut NEXT_LINK_CHECK_MILLIS: u64 = 0;
#[cfg(feature = "pi-sd-transfer")]
fn record_network_progress(status: &network::DhcpStatus) {
    const ATTEMPT_SUMMARY_INTERVAL: u32 = 64;
    const LEASE_INCREASE_THRESHOLD_SECONDS: u64 = 2;

    struct ProgressSnapshot {
        state_code: u32,
        dhcp_attempts: u32,
        transmit_failures: u32,
        lease_remaining_seconds: u64,
    }
    // An impossible initial state code forces the first call to record the state.
    // This static snapshot requires the same exclusive foreground access as the
    // network service. It persists when userspace exits and the service restarts.
    static mut PREVIOUS: ProgressSnapshot = ProgressSnapshot {
        state_code: u32::MAX,
        dhcp_attempts: 0,
        transmit_failures: 0,
        lease_remaining_seconds: 0,
    };
    let state = status.state as u32;
    let remaining = status.lease_remaining_seconds;
    unsafe {
        let previous = &mut *core::ptr::addr_of_mut!(PREVIOUS);
        let attempt_summary = status.attempts != previous.dhcp_attempts
            && (status.attempts.is_power_of_two() || status.attempts % ATTEMPT_SUMMARY_INTERVAL == 0);
        // Log early retry counts at powers of two, then every 64 attempts.
        // State changes and lease increases above two seconds get an immediate
        // flush; ordinary retry/failure summaries use the routine flush policy.
        if state != previous.state_code
            || remaining > previous.lease_remaining_seconds.saturating_add(LEASE_INCREASE_THRESHOLD_SECONDS)
        {
            let label = match status.state {
                network::LeaseState::Selecting => "discovering",
                network::LeaseState::Requesting => "requesting",
                network::LeaseState::Bound => "bound",
                network::LeaseState::Renewing => "renewing",
                network::LeaseState::Rebinding => "rebinding",
            };
            diagnostics::event(format_args!(
                "dhcp {} ip={:?} attempts={} lease_remaining_s={} server={:?} discovery_reason={}",
                label,
                status.address,
                status.attempts,
                remaining,
                status.lease.map(|l| l.server).unwrap_or([0; 4]),
                status.discovery_reason
            ));
            flush_diagnostics(true);
        } else if attempt_summary || status.tx_failures != previous.transmit_failures {
            diagnostics::event(format_args!(
                "dhcp attempts={} transmit_failures={}",
                status.attempts, status.tx_failures
            ));
        }
        // Compare against the preceding poll, including polls that emitted no log.
        *previous = ProgressSnapshot {
            state_code: state,
            dhcp_attempts: status.attempts,
            transmit_failures: status.tx_failures,
            lease_remaining_seconds: remaining,
        };
    }
}
