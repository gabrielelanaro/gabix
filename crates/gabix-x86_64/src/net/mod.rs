//! x86_64 network runtime state backed by `gabix_kernel::net`.

use crate::arch::interrupts::{IrqGuard, IrqMutex};
use crate::process::Pid;
use alloc::sync::Arc;
use gabix_kernel::net::arp::{ArpCache, ArpPacket};
use gabix_kernel::net::udp_socket::{Endpoint, UdpSocket as SharedUdpSocket, UdpTable};
use gabix_kernel::net::NetworkConfig;

pub mod device;
pub mod tcp;

pub(crate) type UdpSocket = SharedUdpSocket<IrqGuard, Pid>;

static CONFIG: IrqMutex<Option<NetworkConfig>> = IrqMutex::new(None);
static ARP_CACHE: IrqMutex<ArpCache> = IrqMutex::new(ArpCache::new());
static UDP_PORTS: UdpTable<IrqGuard, Pid> = UdpTable::new();

/// Replace the stored network settings. lease_seconds is metadata here;
/// this module does not expire or renew leases, flush ARP, or rebind sockets.
pub(crate) fn configure(config: NetworkConfig) {
    *CONFIG.lock() = Some(config);
}

/// Use 0.0.0.0 until configured, including initial DHCP transmissions.
pub(crate) fn source_ip() -> [u8; 4] {
    config().map(|value| value.address).unwrap_or([0; 4])
}

/// Accept limited broadcast and the configured local address.
pub(crate) fn accepts_destination(address: [u8; 4]) -> bool {
    address == [255; 4]
        || config()
            .map(|value| value.accepts_destination(address))
            .unwrap_or(false)
}

pub(crate) fn next_hop_for(dst_ip: [u8; 4]) -> [u8; 4] {
    config()
        .map(|value| value.next_hop_for(dst_ip))
        .unwrap_or(dst_ip)
}

pub(crate) fn config() -> Option<NetworkConfig> {
    *CONFIG.lock()
}

pub(crate) fn arp_lookup(ip: [u8; 4]) -> Option<[u8; 6]> {
    ARP_CACHE.lock().lookup(ip)
}

pub(crate) fn arp_merge(packet: &ArpPacket) -> Option<[u8; 6]> {
    ARP_CACHE.lock().merge(packet)
}

pub(crate) fn bind_udp(socket: &Arc<UdpSocket>, port: u16) -> bool {
    socket.bind(&UDP_PORTS, port)
}

pub(crate) fn deliver_udp(port: u16, sender: Endpoint, payload: &[u8]) -> bool {
    UDP_PORTS.deliver(port, sender, payload, crate::task::wake)
}
