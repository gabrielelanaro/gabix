//! Frame-driven DHCP lease lifetime for a polled network interface.
//! The caller polls with monotonic seconds and delivers incoming Ethernet
//! frames. This object changes the interface address only after accepting a
//! matching server reply; retries and lease expiry advance even without replies.

use crate::device::FrameDevice;
use crate::net::dhcp::{
    DhcpClient, DhcpLease, DhcpOffer, DhcpReply, CLIENT_PORT, SERVER_PORT,
};
use crate::net::stack::{NetworkInterface, MAX_FRAME_LEN};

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

pub struct DhcpStatus {
    pub address: [u8; 4],
    pub mac: [u8; 6],
    pub lease: Option<DhcpLease>,
    pub state: LeaseState,
    pub lease_remaining_seconds: u64,
    pub attempts: u32,
    pub tx_failures: u32,
    pub received_frames: u32,
    pub rejected_dhcp: u32,
    pub lease_losses: u32,
    pub discovery_reason: &'static str,
}

#[derive(Clone, Copy)]
struct ActiveLease {
    lease: DhcpLease,
    server_mac: [u8; 6],
    renew_at: u64,
    rebind_at: u64,
    expires_at: u64,
}

enum Phase {
    Selecting {
        next_retry: u64,
        retry_delay: u64,
    },
    Requesting {
        offer: DhcpOffer,
        next_retry: u64,
        retry_delay: u64,
    },
    Bound(ActiveLease),
    Renewing {
        active: ActiveLease,
        next_retry: u64,
    },
    Rebinding {
        active: ActiveLease,
        next_retry: u64,
    },
}

pub struct DhcpSession {
    interface: NetworkInterface,
    mdns: crate::net::mdns::Host,
    client: DhcpClient,
    phase: Phase,
    now: u64,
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
            mdns: crate::net::mdns::Host::new(),
            client: DhcpClient::new(mac, transaction_id),
            phase: Phase::Selecting {
                next_retry: 0,
                retry_delay: INITIAL_RETRY_SECONDS,
            },
            now: 0,
            attempts: 0,
            tx_failures: 0,
            received_frames: 0,
            rejected_dhcp: 0,
            lease_losses: 0,
            discovery_reason: "startup",
        }
    }

    /// `now` is monotonic elapsed time in seconds.
    /// Advance lease deadlines even when the link is down. Retry discovery
    /// indefinitely; expiry removes the old address before another discovery.
    pub fn poll(&mut self, device: &mut impl FrameDevice, now: u64, link_up: bool) {
        self.now = now;
        if let Some(active) = self.phase.active_lease() {
            if now >= active.expires_at {
                self.restart("lease expired");
            }
        }
        if !link_up {
            return;
        }
        match self.phase {
            Phase::Bound(active) => {
                if now >= active.rebind_at {
                    self.phase = Phase::Rebinding {
                        active,
                        next_retry: now,
                    };
                } else if now >= active.renew_at {
                    self.phase = Phase::Renewing {
                        active,
                        next_retry: now,
                    };
                } else {
                    return;
                }
            }
            Phase::Renewing { active, .. } if now >= active.rebind_at => {
                self.phase = Phase::Rebinding {
                    active,
                    next_retry: now,
                };
            }
            _ => {}
        }
        let sent = match self.phase {
            Phase::Selecting { next_retry, .. } => {
                if now < next_retry {
                    return;
                }
                self.send_discover(device)
            }
            Phase::Requesting {
                offer, next_retry, ..
            } => {
                if now < next_retry {
                    return;
                }
                self.send_dhcp(device, &self.client.request(offer))
            }
            Phase::Renewing { active, next_retry } => {
                if now < next_retry {
                    return;
                }
                let source = self.address();
                self.send_dhcp_to(
                    device,
                    source,
                    active.server_mac,
                    active.lease.server,
                    &self.client.renewal(source),
                )
            }
            Phase::Rebinding { next_retry, .. } => {
                if now < next_retry {
                    return;
                }
                let source = self.address();
                self.send_dhcp_to(
                    device,
                    source,
                    BROADCAST_MAC,
                    BROADCAST_IP,
                    &self.client.renewal(source),
                )
            }
            Phase::Bound(_) => return,
        };
        self.attempts = self.attempts.saturating_add(1);
        if !sent {
            self.tx_failures = self.tx_failures.saturating_add(1);
        }
        match &mut self.phase {
            Phase::Renewing { active, next_retry } => {
                *next_retry =
                    now + ((active.rebind_at.saturating_sub(now)) / 2).max(MIN_LEASE_RETRY_SECONDS);
            }
            Phase::Rebinding { active, next_retry } => {
                *next_retry = now
                    + ((active.expires_at.saturating_sub(now)) / 2).max(MIN_LEASE_RETRY_SECONDS);
            }
            Phase::Selecting {
                next_retry,
                retry_delay,
            } => {
                *next_retry = now + *retry_delay;
                *retry_delay = (*retry_delay * 2).min(MAX_DISCOVERY_RETRY_SECONDS);
            }
            Phase::Requesting {
                next_retry,
                retry_delay,
                ..
            } => {
                *next_retry = now + *retry_delay;
                *retry_delay = (*retry_delay * 2).min(MAX_DISCOVERY_RETRY_SECONDS);
                // An unanswered REQUEST must eventually allow another server's offer.
                if *retry_delay == MAX_DISCOVERY_RETRY_SECONDS {
                    self.restart("request timed out");
                }
            }
            Phase::Bound(_) => {}
        }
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
            Some(DhcpReply::Offer(offer)) if matches!(self.phase, Phase::Selecting { .. }) => {
                self.phase = Phase::Requesting {
                    offer,
                    next_retry: self.now + INITIAL_RETRY_SECONDS,
                    retry_delay: INITIAL_RETRY_SECONDS,
                };
                self.attempts = self.attempts.saturating_add(1);
                if !self.send_dhcp(device, &self.client.request(offer)) {
                    self.tx_failures = self.tx_failures.saturating_add(1);
                }
            }
            Some(DhcpReply::Nak { server })
                if !matches!(self.phase, Phase::Selecting { .. }) && self.server_matches(server) =>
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

    pub fn restart(&mut self, reason: &'static str) {
        self.discovery_reason = reason;
        if self.is_configured() {
            self.lease_losses = self.lease_losses.saturating_add(1);
        }
        self.interface.configure(UNSPECIFIED_IP);
        self.client.restart();
        self.phase = Phase::Selecting {
            next_retry: self.now,
            retry_delay: INITIAL_RETRY_SECONDS,
        };
    }

    pub fn status(&self) -> DhcpStatus {
        let active = self.phase.active_lease();
        DhcpStatus {
            address: self.address(),
            mac: self.interface.mac_address(),
            lease: active.map(|active| active.lease),
            state: self.phase.state(),
            lease_remaining_seconds: active
                .map(|active| active.expires_at.saturating_sub(self.now))
                .unwrap_or(0),
            attempts: self.attempts,
            tx_failures: self.tx_failures,
            received_frames: self.received_frames,
            rejected_dhcp: self.rejected_dhcp,
            lease_losses: self.lease_losses,
            discovery_reason: self.discovery_reason,
        }
    }

    fn accept_lease(&mut self, lease: DhcpLease, server_mac: [u8; 6]) -> NetworkEvent {
        let expected = match self.phase {
            Phase::Requesting { offer, .. } => Some(offer.address),
            Phase::Renewing { .. } | Phase::Rebinding { .. } => Some(self.address()),
            Phase::Selecting { .. } | Phase::Bound(_) => None,
        };
        let Some(address) = lease
            .address(self.address())
            .filter(|&address| expected == Some(address))
        else {
            self.rejected_dhcp += 1;
            return NetworkEvent::None;
        };
        let (renewal, rebinding) = lease.renewal_delays();
        self.interface.configure(address);
        self.phase = Phase::Bound(ActiveLease {
            lease,
            server_mac,
            renew_at: self.now + renewal,
            rebind_at: self.now + rebinding,
            expires_at: self.now + u64::from(lease.lease_seconds),
        });
        NetworkEvent::Configured
    }

    pub fn address(&self) -> [u8; 4] {
        self.interface.address()
    }

    /// Advance name probing and announcements independently of DHCP retries.
    pub fn poll_discovery(&mut self, device: &mut impl FrameDevice, now_ms: u64) {
        self.mdns.poll(&self.interface, device, now_ms);
    }

    pub fn send_discover(&self, device: &mut impl FrameDevice) -> bool {
        self.send_dhcp(device, &self.client.discover())
    }

    fn server_matches(&self, server: [u8; 4]) -> bool {
        match self.phase {
            Phase::Selecting { .. } => false,
            Phase::Requesting { offer, .. } => offer.server == server,
            Phase::Bound(active) | Phase::Renewing { active, .. } => active.lease.server == server,
            Phase::Rebinding { .. } => true,
        }
    }

    pub fn interface(&self) -> &NetworkInterface {
        &self.interface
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
                (source, CLIENT_PORT),
                mac,
                (ip, SERVER_PORT),
                payload,
                &mut frame,
            )
            .map(|n| device.transmit(&frame[..n]))
            .unwrap_or(false)
    }
}

impl Phase {
    fn state(&self) -> LeaseState {
        match self {
            Self::Selecting { .. } => LeaseState::Selecting,
            Self::Requesting { .. } => LeaseState::Requesting,
            Self::Bound(_) => LeaseState::Bound,
            Self::Renewing { .. } => LeaseState::Renewing,
            Self::Rebinding { .. } => LeaseState::Rebinding,
        }
    }

    fn active_lease(&self) -> Option<ActiveLease> {
        match self {
            Self::Bound(active)
            | Self::Renewing { active, .. }
            | Self::Rebinding { active, .. } => Some(*active),
            Self::Selecting { .. } | Self::Requesting { .. } => None,
        }
    }
}
