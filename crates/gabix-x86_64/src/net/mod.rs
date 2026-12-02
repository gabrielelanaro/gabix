//! Small network protocol helpers.

use crate::arch::interrupts::IrqMutex;

pub mod arp;
pub mod device;
pub mod ethernet;
pub mod icmp;
pub mod ipv4;
pub(crate) mod socket;
pub mod tcp;
pub mod udp;

// Default QEMU user-network addresses. Packet transmission reads CONFIG
// through source_ip() and gateway_ip().
const OUR_IP: [u8; 4] = [10, 0, 2, 15];
const GATEWAY_IP: [u8; 4] = [10, 0, 2, 2];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct NetworkConfig {
    pub address: [u8; 4],
    pub subnet_mask: [u8; 4],
    pub gateway: [u8; 4],
    pub dns: [u8; 4],
    pub lease_seconds: u32,
}

static CONFIG: IrqMutex<Option<NetworkConfig>> = IrqMutex::new(None);

/// Replace the stored network settings. lease_seconds is metadata here;
/// this module does not expire or renew leases, flush ARP, or rebind sockets.
pub fn configure(config: NetworkConfig) {
    *CONFIG.lock() = Some(config);
}

/// Use 0.0.0.0 until configured, including initial DHCP transmissions.
pub fn source_ip() -> [u8; 4] {
    config().map(|value| value.address).unwrap_or([0; 4])
}

/// Accept limited broadcast and the configured local address. Subnet-directed
/// broadcast, multicast and other unicast addresses are not accepted here.
pub(crate) fn accepts_destination(address: [u8; 4]) -> bool {
    address == [255; 4]
        || config()
            .map(|value| value.address == address)
            .unwrap_or(false)
}

pub fn config() -> Option<NetworkConfig> {
    *CONFIG.lock()
}

fn gateway_ip() -> Option<[u8; 4]> {
    config().map(|value| value.gateway)
}
