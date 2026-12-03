use core::arch::asm;
#[cfg(not(target_vendor = "qemu"))]
use super::startup::flush_diagnostics;
use crate::drivers;
#[cfg(not(target_vendor = "qemu"))]
use crate::boot::trial as boot_trial;
#[cfg(not(target_vendor = "qemu"))]
use crate::diagnostics::journal as diagnostics;
#[cfg(not(target_vendor = "qemu"))]
use crate::management::service as sd_transfer;
use super::startup::write_line;
use gabix_kernel::net::dhcp_client as network;
use gabix_kernel::serial;
use gabix_kernel::device::FrameDevice;
use network::{DhcpSession, NetworkEvent};
#[cfg(not(target_vendor = "qemu"))]
pub(super) static mut PI_SD_TRANSFER: Option<sd_transfer::Receiver> = None;
// Fixed transaction ID used by the boot diagnostics on both platforms.
const BOOT_DHCP_TRANSACTION_ID: u32 = 0x4741_4258;
const USB_HUB_DEVICE_CLASS: u8 = 9;
#[cfg(not(target_vendor = "qemu"))]
const SUPPORTED_WIFI_USB_ID: (u16, u16) = (0x0bda, 0x8176);
#[cfg(not(target_vendor = "qemu"))]
const ETHERNET_SETTLE_MICROS: u32 = 5_000_000;
// Pi timer ticks are 10 ms. These windows start when device setup completes.
#[cfg(not(target_vendor = "qemu"))]
const BOOT_NETWORK_WINDOW_TICKS: u64 = 2_000;
#[cfg(target_vendor = "qemu")]
const BOOT_NETWORK_WINDOW_TICKS: u64 = 200;

pub(super) static mut PI_NETWORK: Option<drivers::net::usb_adapters::UsbEthernet> = None;
pub(super) static mut PI_DHCP: Option<DhcpSession> = None;
pub(super) unsafe fn initialize_pi_network(console: &mut impl serial::Write) {
    if let Some(mut usb) = drivers::usb::dwc2::Dwc2::initialize() {
        if let Some(device) = usb.enumerate_root() {
            write_line(console, b"gabix raspi2b usb enumerated");
            let network_device = if device.device_class == USB_HUB_DEVICE_CLASS {
                #[cfg(not(target_vendor = "qemu"))]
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
                #[cfg(target_vendor = "qemu")]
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

unsafe fn start_pi_network(console: &mut impl serial::Write, mut network: drivers::net::usb_adapters::UsbEthernet) {
    #[cfg(not(target_vendor = "qemu"))]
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
    let session = poll_pi_boot_network(console, &mut network);
    PI_NETWORK = Some(network);
    PI_DHCP = Some(session);
}

unsafe fn poll_pi_boot_network(console: &mut impl serial::Write, network: &mut drivers::net::usb_adapters::UsbEthernet) -> DhcpSession {
    // Initial network work is bounded by the timer window below. The
    // persistent service keeps the session even if DHCP is unfinished.
    let mut session = DhcpSession::new(network.mac_address(), BOOT_DHCP_TRANSACTION_ID);
    #[cfg(target_vendor = "qemu")]
    let mut next_discover = drivers::timer::ticks();
    let deadline = drivers::timer::ticks() + BOOT_NETWORK_WINDOW_TICKS;
    while drivers::timer::ticks() < deadline {
        #[cfg(target_vendor = "qemu")]
        let now = drivers::timer::ticks();
        #[cfg(not(target_vendor = "qemu"))]
        {
            let link = network.link_up() != Some(false);
            session.poll(network, drivers::timer::uptime_millis()/1000, link);
            session.poll_discovery(network, drivers::timer::uptime_millis());
            record_network_progress(&session.status());
            boot_trial::refresh();
            flush_diagnostics(false);
        }
        #[cfg(target_vendor = "qemu")]
        if !session.is_configured() && now >= next_discover {
            write_line(console, b"gabix raspi2b dhcp discover");
            if session.send_discover(network) {
                write_line(console, b"gabix raspi2b dhcp tx ok");
            } else {
                write_line(console, b"gabix raspi2b dhcp tx failed");
            }
            next_discover = now + 100;
        }
        if let Some(frame) = network.receive() {
            match session.handle_frame(network, frame.bytes()) {
                NetworkEvent::Configured => {
                    write_line(console, b"gabix raspi2b dhcp configured");
                    #[cfg(not(target_vendor = "qemu"))]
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
        #[cfg(not(target_vendor = "qemu"))]
        if let Some(event) = network.take_wifi_event() {
            diagnostics::event(format_args!("wifi {event:?}"));
        }
        asm!("wfi");
    }
    session
}

/// Service DHCP and at most one received frame on core zero. The idle loop,
/// the socket syscall path, and the timer path interrupting init in user mode
/// each have exclusive access. Interrupts arriving in kernel mode skip polling.
/// Device polling and SD writes can delay the caller beyond its polling interval.
pub(crate) fn poll_ethernet_and_reply(console: &mut impl serial::Write, _next_dhcp_discover_tick: &mut u64) {
    unsafe {
        let network = &mut *core::ptr::addr_of_mut!(PI_NETWORK);
        let session = &mut *core::ptr::addr_of_mut!(PI_DHCP);
        if let (Some(network), Some(session)) = (network.as_mut(), session.as_mut()) {
            #[cfg(target_vendor = "qemu")]
            let current_tick = drivers::timer::ticks();
            #[cfg(not(target_vendor = "qemu"))]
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
            #[cfg(target_vendor = "qemu")]
            if !session.is_configured() && current_tick >= *_next_dhcp_discover_tick {
                session.send_discover(network);
                *_next_dhcp_discover_tick = current_tick + DHCP_DISCOVER_INTERVAL_TICKS;
            }
            #[cfg(not(target_vendor = "qemu"))]
            crate::board::socket_hooks::flush(network, session.address());
            // Give the update/management protocol first access to this frame.
            // A handled request returns immediately, postponing Wi-Fi event logging
            // until a later call. Other frames go through DHCP/ARP/echo handling.
            if let Some(frame) = network.receive() {
                #[cfg(not(target_vendor = "qemu"))]
                crate::board::socket_hooks::receive(session.address(), network.mac_address(), frame.bytes());
                #[cfg(not(target_vendor = "qemu"))]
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
            #[cfg(not(target_vendor = "qemu"))]
            if let Some(event) = network.take_wifi_event() {
                if matches!(event, drivers::net::wifi_station::Event::State(drivers::net::wifi_station::State::Online)) {
                    session.restart("wifi associated");
                }
                diagnostics::event(format_args!("wifi {event:?}"));
            }
        }
    }
}

#[cfg(not(target_vendor = "qemu"))]
// Numeric values are also exposed by the management status packet.
const LINK_UNKNOWN: u32 = 0;
#[cfg(not(target_vendor = "qemu"))]
const LINK_DOWN: u32 = 1;
#[cfg(not(target_vendor = "qemu"))]
const LINK_UP: u32 = 2;
#[cfg(not(target_vendor = "qemu"))]
const LINK_CHECK_INTERVAL_MILLIS: u64 = 2000;
#[cfg(target_vendor = "qemu")]
const DHCP_DISCOVER_INTERVAL_TICKS: u64 = 100; // One second at the Pi timer's 100 Hz.
#[cfg(not(target_vendor = "qemu"))]
static mut LINK_STATUS: u32 = LINK_UNKNOWN;
#[cfg(not(target_vendor = "qemu"))]
static mut NEXT_LINK_CHECK_MILLIS: u64 = 0;
#[cfg(not(target_vendor = "qemu"))]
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
            && (status.attempts.is_power_of_two() || status.attempts.is_multiple_of(ATTEMPT_SUMMARY_INTERVAL));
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
