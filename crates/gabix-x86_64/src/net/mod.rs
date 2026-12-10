//! x86_64 network runtime state backed by `gabix_kernel::net`.

use crate::arch::interrupts::{IrqGuard, IrqMutex};
use crate::process::Pid;
use alloc::sync::Arc;
use alloc::vec::Vec;
use gabix_kernel::net::arp::{ArpCache, ArpPacket};
use gabix_kernel::net::tcp::Endpoints;
use gabix_kernel::net::tcp_socket::{
    Outbound, TcpListener as SharedTcpListener, TcpStream as SharedTcpStream, TcpTable,
};
use gabix_kernel::net::udp_socket::{Endpoint, UdpSocket as SharedUdpSocket, UdpTable};
use gabix_kernel::net::NetworkConfig;

pub mod device;

pub(crate) type UdpSocket = SharedUdpSocket<IrqGuard, Pid>;
pub(crate) type TcpListener = SharedTcpListener<IrqGuard, Pid>;
pub(crate) type TcpStream = SharedTcpStream<IrqGuard, Pid>;

// Current x86 timer rate is 100 Hz (10 ms per tick).
const MILLIS_PER_TICK: u64 = 10;

static CONFIG: IrqMutex<Option<NetworkConfig>> = IrqMutex::new(None);
static ARP_CACHE: IrqMutex<ArpCache> = IrqMutex::new(ArpCache::new());
static UDP_PORTS: UdpTable<IrqGuard, Pid> = UdpTable::new();
static TCP_TABLE: TcpTable<IrqGuard, Pid> = TcpTable::new();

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

pub(crate) fn bind_udp(port: u16, nonblocking: bool) -> Option<Arc<UdpSocket>> {
    UDP_PORTS.bind(port, nonblocking)
}

pub(crate) fn deliver_udp(port: u16, sender: Endpoint, payload: &[u8]) -> bool {
    UDP_PORTS.deliver(port, sender, payload, crate::task::wake)
}

pub(crate) fn tcp_port_available(port: u16) -> bool {
    TCP_TABLE.port_available(port)
}

pub(crate) fn listen_tcp(port: u16, backlog: usize) -> Option<Arc<TcpListener>> {
    TCP_TABLE.listen(port, backlog)
}

pub(crate) fn connect_tcp(endpoints: Endpoints, isn: u32) -> Option<(Arc<TcpStream>, Outbound)> {
    TCP_TABLE.connect(endpoints, isn, now_ms())
}

pub(crate) fn receive_tcp(src_ip: [u8; 4], dst_ip: [u8; 4], bytes: &[u8]) -> Option<Outbound> {
    TCP_TABLE.receive(src_ip, dst_ip, bytes, now_ms(), crate::task::wake)
}

pub(crate) fn poll_tcp_retransmit() -> Vec<Outbound> {
    TCP_TABLE.poll_retransmit(now_ms(), crate::task::wake)
}

pub(crate) fn now_ms() -> u64 {
    (crate::arch::timer_ticks() as u64).saturating_mul(MILLIS_PER_TICK)
}
