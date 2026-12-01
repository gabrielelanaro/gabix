use core::arch::asm;
#[cfg(feature = "pi-sd-transfer")]
use super::startup::flush_diagnostics;
use crate::drivers;
#[cfg(feature = "pi-sd-transfer")]
use crate::boot::trial as boot_trial;
#[cfg(feature = "pi-sd-transfer")]
use crate::diagnostics::journal as diagnostics;
#[cfg(feature = "pi-sd-transfer")]
use crate::management::service as sd_transfer;
use super::startup::write_line;
use gabix_kernel::net::dhcp_client as network;
use gabix_armv7::drivers::serial::pl011::Pl011;
use gabix_kernel::device::FrameDevice;
use network::{DhcpSession, NetworkEvent};
#[cfg(feature = "pi-sd-transfer")]
pub(super) static mut PI_SD_TRANSFER: Option<sd_transfer::Receiver> = None;
// Fixed transaction ID used by the boot diagnostics on both platforms.
const BOOT_DHCP_TRANSACTION_ID: u32 = 0x4741_4258;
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
#[cfg(not(feature = "pi-uart-user"))]
pub(super) const AFTER_USER_DISCOVER_INTERVAL_TICKS: u64 = 500;

#[cfg(any(feature = "pi-hardware", feature = "pi-lifecycle", feature = "pi-uart-user"))]
pub(super) static mut PI_NETWORK: Option<drivers::net::usb_adapters::UsbEthernet> = None;
#[cfg(any(feature = "pi-hardware", feature = "pi-lifecycle", feature = "pi-uart-user"))]
pub(super) static mut PI_DHCP: Option<DhcpSession> = None;
#[cfg(any(not(feature = "pi-uart-user"), feature = "pi-hardware"))]
pub(super) unsafe fn initialize_pi_network(console: &mut Pl011) {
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
                        drivers::watchdog::bcm2835::arm_deadman(super::startup::BOOT_WATCHDOG_SECONDS);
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
pub(crate) fn poll_ethernet_and_reply(console: &mut Pl011, _next_dhcp_discover_tick: &mut u64) {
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
            crate::board::socket_hooks::flush(network, session.address());
            // Give the update/management protocol first access to this frame.
            // A handled request returns immediately, postponing Wi-Fi event logging
            // until a later call. Other frames go through DHCP/ARP/echo handling.
            if let Some(frame) = network.receive() {
                #[cfg(feature = "pi-sd-transfer")]
                crate::board::socket_hooks::receive(session.address(), network.mac_address(), frame.bytes());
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
