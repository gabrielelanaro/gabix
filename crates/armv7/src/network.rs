//! Frame-driven DHCP lease lifetime for the ARM network service.
//! The caller polls with monotonic seconds and delivers incoming Ethernet
//! frames. This object changes the interface address only after accepting a
//! matching server reply; retries and lease expiry advance even without replies.

use gabix_kernel::device::FrameDevice;
use gabix_kernel::net::dhcp::{
    DhcpClient, DhcpLease, DhcpOffer, DhcpReply, CLIENT_PORT, SERVER_PORT,
};
use gabix_kernel::net::stack::{NetworkInterface, MAX_FRAME_LEN};

// Client retry policy. Discovery/request back off exponentially; renewal and
// rebinding retry halfway to their next deadline with a 60-second floor.
const INITIAL_RETRY_SECONDS: u64 = 4;
const MAX_DISCOVERY_RETRY_SECONDS: u64 = 64;
const MIN_LEASE_RETRY_SECONDS: u64 = 60;
const UNSPECIFIED_IP: [u8; 4] = [0; 4];
const BROADCAST_IP: [u8; 4] = [255; 4];
const BROADCAST_MAC: [u8; 6] = [0xff; 6];

pub enum NetworkEvent {
    None,
    Configured,
    ReplyTransmitted(bool),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum LeaseState {
    /// Broadcast Discover and wait for a usable offer.
    Selecting,
    /// Request the selected offer and wait for its server to acknowledge.
    Requesting,
    /// Use the accepted address until renewal becomes due.
    Bound,
    /// Ask the original server to extend the lease.
    Renewing,
    /// Broadcast a renewal request so another server can answer.
    Rebinding,
}

pub(super) struct DhcpStatus {
    pub(super) address: [u8; 4],
    pub(super) mac: [u8; 6],
    pub(super) lease: Option<DhcpLease>,
    pub(super) state: LeaseState,
    pub(super) lease_remaining_seconds: u64,
    pub(super) attempts: u32,
    pub(super) tx_failures: u32,
    pub(super) received_frames: u32,
    pub(super) rejected_dhcp: u32,
    pub(super) lease_losses: u32,
    pub(super) discovery_reason: &'static str,
}

pub struct DhcpSession {
    interface: NetworkInterface,
    mdns: gabix_kernel::net::mdns::Host,
    client: DhcpClient,
    offer: Option<DhcpOffer>,
    lease: Option<DhcpLease>,
    state: LeaseState,
    server_mac: [u8; 6],
    now: u64,
    next_retry: u64,
    retry_delay: u64,
    renew_at: u64,
    rebind_at: u64,
    expires_at: u64,
    attempts: u32,
    tx_failures: u32,
    received_frames: u32,
    rejected_dhcp: u32,
    lease_losses: u32,
    discovery_reason: &'static str,
}

impl DhcpSession {
    pub const fn new(mac: [u8; 6], transaction_id: u32) -> Self {
        Self {
            interface: NetworkInterface::new(mac, UNSPECIFIED_IP),
            mdns: gabix_kernel::net::mdns::Host::new(),
            client: DhcpClient::new(mac, transaction_id),
            offer: None,
            lease: None,
            state: LeaseState::Selecting,
            server_mac: [0; 6],
            now: 0,
            next_retry: 0,
            retry_delay: INITIAL_RETRY_SECONDS,
            renew_at: 0,
            rebind_at: 0,
            expires_at: 0,
            attempts: 0,
            tx_failures: 0,
            received_frames: 0,
            rejected_dhcp: 0,
            lease_losses: 0,
            discovery_reason: "startup",
        }
    }

    pub fn restart(&mut self, reason: &'static str) {
        self.discovery_reason = reason;
        self.renew_at = 0;
        self.rebind_at = 0;
        self.expires_at = 0;
        if self.is_configured() {
            self.lease_losses = self.lease_losses.saturating_add(1);
        }
        self.interface.configure(UNSPECIFIED_IP);
        self.client.restart();
        self.offer = None;
        self.lease = None;
        self.state = LeaseState::Selecting;
        self.next_retry = self.now;
        self.retry_delay = INITIAL_RETRY_SECONDS;
    }

    pub fn address(&self) -> [u8; 4] {
        self.interface.address()
    }

    /// Advance name probing and announcements independently of DHCP retries.
    pub fn poll_discovery(&mut self, device: &mut impl FrameDevice, now_ms: u64) {
        self.mdns.poll(&self.interface, device, now_ms);
    }

    pub(super) fn status(&self) -> DhcpStatus {
        DhcpStatus {
            address: self.address(),
            mac: self.interface.mac_address(),
            lease: self.lease,
            state: self.state,
            lease_remaining_seconds: self.expires_at.saturating_sub(self.now),
            attempts: self.attempts,
            tx_failures: self.tx_failures,
            received_frames: self.received_frames,
            rejected_dhcp: self.rejected_dhcp,
            lease_losses: self.lease_losses,
            discovery_reason: self.discovery_reason,
        }
    }

    /// `now` is monotonic elapsed time in seconds.
    /// Advance lease deadlines even when the link is down. Retry discovery
    /// indefinitely; expiry removes the old address before another discovery.
    pub fn poll(&mut self, device: &mut impl FrameDevice, now: u64, link_up: bool) {
        self.now = now;
        if self.is_configured() && now >= self.expires_at {
            self.restart("lease expired");
        }
        if !link_up {
            return;
        }
        if self.is_configured() {
            let state = if now >= self.rebind_at {
                LeaseState::Rebinding
            } else if now >= self.renew_at {
                LeaseState::Renewing
            } else {
                LeaseState::Bound
            };
            if state != self.state {
                self.state = state;
                self.next_retry = now;
            }
            if self.state == LeaseState::Bound {
                return;
            }
        }
        if now < self.next_retry {
            return;
        }
        let sent = match self.state {
            LeaseState::Selecting => self.send_discover(device),
            LeaseState::Requesting => self
                .offer
                .is_some_and(|offer| self.send_dhcp(device, &self.client.request(offer))),
            LeaseState::Renewing | LeaseState::Rebinding => {
                let source = self.address();
                let (mac, ip) = if self.state == LeaseState::Renewing {
                    (self.server_mac, self.lease.unwrap().server)
                } else {
                    (BROADCAST_MAC, BROADCAST_IP)
                };
                self.send_dhcp_to(device, source, mac, ip, &self.client.renewal(source))
            }
            LeaseState::Bound => return,
        };
        self.attempts = self.attempts.saturating_add(1);
        if !sent {
            self.tx_failures = self.tx_failures.saturating_add(1);
        }
        if matches!(self.state, LeaseState::Renewing | LeaseState::Rebinding) {
            let deadline = if self.state == LeaseState::Renewing {
                self.rebind_at
            } else {
                self.expires_at
            };
            self.next_retry =
                now + ((deadline.saturating_sub(now)) / 2).max(MIN_LEASE_RETRY_SECONDS);
        } else {
            self.next_retry = now + self.retry_delay;
            self.retry_delay = (self.retry_delay * 2).min(MAX_DISCOVERY_RETRY_SECONDS);
            // An unanswered REQUEST must eventually allow another server's offer.
            if self.state == LeaseState::Requesting
                && self.retry_delay == MAX_DISCOVERY_RETRY_SECONDS
            {
                self.restart("request timed out");
            }
        }
    }

    pub fn send_discover(&self, device: &mut impl FrameDevice) -> bool {
        self.send_dhcp(device, &self.client.discover())
    }

    pub fn handle_frame(&mut self, device: &mut impl FrameDevice, bytes: &[u8]) -> NetworkEvent {
        self.received_frames = self.received_frames.saturating_add(1);
        if self.mdns.handle(&self.interface, device, bytes) {
            return NetworkEvent::None;
        }
        let mut reply = [0u8; MAX_FRAME_LEN];
        if self.is_configured() {
            if let Some(length) = self.interface.reply(bytes, &mut reply) {
                let sent = device.transmit(&reply[..length]);
                if !sent {
                    self.tx_failures = self.tx_failures.saturating_add(1);
                }
                return NetworkEvent::ReplyTransmitted(sent);
            }
        }
        let Some(datagram) = self.interface.receive_udp(bytes) else {
            return NetworkEvent::None;
        };
        if datagram.source_port != SERVER_PORT || datagram.destination_port != CLIENT_PORT {
            return NetworkEvent::None;
        }
        match self.client.parse_reply(datagram.payload) {
            Some(DhcpReply::Offer(offer)) if self.state == LeaseState::Selecting => {
                self.offer = Some(offer);
                self.state = LeaseState::Requesting;
                self.retry_delay = INITIAL_RETRY_SECONDS;
                self.next_retry = self.now + INITIAL_RETRY_SECONDS;
                self.attempts = self.attempts.saturating_add(1);
                if !self.send_dhcp(device, &self.client.request(offer)) {
                    self.tx_failures = self.tx_failures.saturating_add(1);
                }
            }
            Some(DhcpReply::Nak { server })
                if self.state != LeaseState::Selecting && self.server_matches(server) =>
            {
                self.restart("server rejected lease");
            }
            Some(DhcpReply::Ack(lease)) if self.server_matches(lease.server) => {
                return self.accept_lease(lease, datagram.source_mac);
            }
            _ => self.rejected_dhcp = self.rejected_dhcp.saturating_add(1),
        }
        NetworkEvent::None
    }

    fn server_matches(&self, server: [u8; 4]) -> bool {
        let selected = self
            .offer
            .map(|offer| offer.server)
            .or(self.lease.map(|lease| lease.server));
        self.state == LeaseState::Rebinding || selected == Some(server)
    }

    fn accept_lease(&mut self, lease: DhcpLease, server_mac: [u8; 6]) -> NetworkEvent {
        let expected = if self.state == LeaseState::Requesting {
            self.offer.map(|o| o.address)
        } else if matches!(self.state, LeaseState::Renewing | LeaseState::Rebinding) {
            Some(self.address())
        } else {
            None
        };
        let Some(address) = lease
            .address(self.address())
            .filter(|&address| expected == Some(address))
        else {
            self.rejected_dhcp += 1;
            return NetworkEvent::None;
        };
        let (renewal, rebinding) = lease.renewal_delays();
        self.renew_at = self.now + renewal;
        self.rebind_at = self.now + rebinding;
        self.expires_at = self.now + u64::from(lease.lease_seconds);
        self.server_mac = server_mac;
        self.interface.configure(address);
        self.lease = Some(lease);
        self.offer = None;
        self.state = LeaseState::Bound;
        NetworkEvent::Configured
    }

    #[cfg(feature = "pi-sd-transfer")]
    pub fn handle_sd_transfer(
        &self,
        device: &mut impl FrameDevice,
        bytes: &[u8],
        receiver: &mut crate::sd_transfer::Receiver,
    ) -> bool {
        let Some(datagram) = self.interface.receive_udp(bytes) else {
            return false;
        };
        if !self.is_configured()
            || datagram.destination_ip != self.interface.address()
            || datagram.destination_port != crate::sd_transfer::PORT
        {
            return false;
        }
        let mut payload = [0; 584];
        if let Some(length) = receiver.handle(
            (datagram.source_ip, datagram.source_port),
            datagram.payload,
            &mut payload,
        ) {
            let mut frame = [0; MAX_FRAME_LEN];
            if let Some(frame_length) = self.interface.write_udp(
                datagram.source_mac,
                datagram.source_ip,
                crate::sd_transfer::PORT,
                datagram.source_port,
                &payload[..length],
                &mut frame,
            ) {
                receiver.transmitted(device.transmit(&frame[..frame_length]));
            }
        }
        true
    }

    pub fn is_configured(&self) -> bool {
        self.interface.address() != UNSPECIFIED_IP
    }

    fn send_dhcp(&self, device: &mut impl FrameDevice, payload: &[u8]) -> bool {
        self.send_dhcp_to(device, UNSPECIFIED_IP, BROADCAST_MAC, BROADCAST_IP, payload)
    }
    fn send_dhcp_to(
        &self,
        device: &mut impl FrameDevice,
        source: [u8; 4],
        mac: [u8; 6],
        ip: [u8; 4],
        payload: &[u8],
    ) -> bool {
        let mut frame = [0u8; MAX_FRAME_LEN];
        self.interface
            .write_udp_from(
                source,
                mac,
                ip,
                CLIENT_PORT,
                SERVER_PORT,
                payload,
                &mut frame,
            )
            .map(|n| device.transmit(&frame[..n]))
            .unwrap_or(false)
    }
}
