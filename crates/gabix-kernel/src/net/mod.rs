//! Architecture-independent network packet formats and shared transport state.

pub mod arp;
mod checksum;
pub(crate) mod dhcp;
pub mod dhcp_client;
pub mod ethernet;
pub mod icmp;
pub mod ipv4;
pub(crate) mod mdns;
pub mod stack;
pub mod tcp;
pub mod tcp_connection;
pub mod udp;
pub mod udp_socket;
pub mod wifi;
pub mod wpa2;

const IPV4_LIMITED_BROADCAST: [u8; 4] = [255; 4];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct NetworkConfig {
    pub address: [u8; 4],
    pub subnet_mask: [u8; 4],
    pub gateway: [u8; 4],
    pub dns: [u8; 4],
    pub lease_seconds: u32,
}

impl NetworkConfig {
    /// Accept limited broadcast and the configured local address. Subnet-directed
    /// broadcast, multicast and other unicast addresses are not accepted here.
    pub fn accepts_destination(&self, address: [u8; 4]) -> bool {
        address == IPV4_LIMITED_BROADCAST || address == self.address
    }

    /// Return `dst_ip` when it falls on the configured subnet, or `gateway` otherwise.
    pub fn next_hop_for(&self, dst_ip: [u8; 4]) -> [u8; 4] {
        let on_subnet = (0..4)
            .all(|i| dst_ip[i] & self.subnet_mask[i] == self.address[i] & self.subnet_mask[i]);
        if on_subnet {
            dst_ip
        } else {
            self.gateway
        }
    }
}
