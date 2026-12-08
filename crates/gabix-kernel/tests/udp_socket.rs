use gabix_kernel::net::arp::{ArpCache, ArpPacket};
use gabix_kernel::net::udp_socket::{Endpoint, UdpSocket, UdpTable};
use gabix_kernel::net::NetworkConfig;
use gabix_kernel::sync::InterruptGuard;

struct NoopGuard;

impl InterruptGuard for NoopGuard {
    fn enter() -> Self {
        Self
    }
}

#[test]
fn network_config_routes_subnet_and_filters_destinations() {
    let config = NetworkConfig {
        address: [10, 0, 2, 15],
        subnet_mask: [255, 255, 255, 0],
        gateway: [10, 0, 2, 2],
        dns: [10, 0, 2, 3],
        lease_seconds: 600,
    };

    assert!(config.accepts_destination([10, 0, 2, 15]));
    assert!(config.accepts_destination([255, 255, 255, 255]));
    assert!(!config.accepts_destination([10, 0, 2, 16]));
    assert_eq!(config.next_hop_for([10, 0, 2, 99]), [10, 0, 2, 99]);
    assert_eq!(config.next_hop_for([1, 1, 1, 1]), [10, 0, 2, 2]);
}

#[test]
fn arp_cache_learns_and_updates_neighbors() {
    let mut cache = ArpCache::new();
    let req = ArpPacket::request([1, 2, 3, 4, 5, 6], [10, 0, 2, 2], [10, 0, 2, 15]);
    assert_eq!(cache.merge(&req), None);
    assert_eq!(cache.lookup([10, 0, 2, 2]), Some([1, 2, 3, 4, 5, 6]));

    let updated = ArpPacket::request([6, 5, 4, 3, 2, 1], [10, 0, 2, 2], [10, 0, 2, 15]);
    assert_eq!(cache.merge(&updated), Some([1, 2, 3, 4, 5, 6]));
    assert_eq!(cache.lookup([10, 0, 2, 2]), Some([6, 5, 4, 3, 2, 1]));
}

#[test]
fn udp_socket_binds_delivers_wakes_and_releases_on_drop() {
    let table: UdpTable<NoopGuard, u64> = UdpTable::new();
    let sock = UdpSocket::new(false);
    assert!(!sock.bind(&table, 0));
    assert!(sock.bind(&table, 5555));
    assert!(!sock.bind(&table, 5556));
    assert_eq!(sock.local_port(), Some(5555));

    let competing = UdpSocket::new(true);
    assert!(!competing.bind(&table, 5555));
    assert!(competing.is_nonblocking());

    assert!(sock.register_waiter_if_empty(7));
    assert!(sock.register_poll_waiter_if_empty(8));
    assert!(sock.register_poll_waiter_if_empty(9));
    sock.remove_poll_waiter(8);

    let sender = Endpoint {
        ip: [10, 0, 2, 2],
        port: 40000,
    };
    let mut woken = Vec::new();
    assert!(table.deliver(5555, sender, b"ping", |w| {
        // Verify all locks were dropped before wake is called.
        assert!(sock.is_readable());
        woken.push(w);
    }));
    assert_eq!(woken, vec![7, 9]);
    assert!(!sock.register_waiter_if_empty(10));

    let datagram = sock.pop().expect("datagram queued");
    assert_eq!(datagram.sender, sender);
    assert_eq!(datagram.payload, b"ping");
    assert!(!sock.is_readable());

    // Dropping the last Arc allows a new socket to rebind the port.
    drop(sock);
    assert!(!table.deliver(5555, sender, b"dropped", |_| {}));
    assert!(competing.bind(&table, 5555));
}
