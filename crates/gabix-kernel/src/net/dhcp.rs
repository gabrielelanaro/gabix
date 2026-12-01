//! Dynamic Host Configuration Protocol (DHCPv4) packets: RFC 2131/2132.
//!
//! DHCP reuses the BOOTP header. We read/write its operation (byte 0), hardware
//! type/length (1/2), transaction ID (4..8), flags (10..12), client address
//! (12..16), offered address (16..20), server address (20..24), and client MAC
//! (28..34). The fixed 236-byte header is followed by the four-byte DHCP cookie.
//! Options follow as code/length/value records; PAD and END have no length.
//! Multi-byte numbers use network order (most significant byte first).

pub(crate) const CLIENT_PORT: u16 = 68;
pub(crate) const SERVER_PORT: u16 = 67;
const DISCOVER: u8 = 1;
const OFFER: u8 = 2;
const REQUEST: u8 = 3;
const ACK: u8 = 5;
const NAK: u8 = 6;

const BOOTP_REQUEST: u8 = 1;
const BOOTP_REPLY: u8 = 2;
const HARDWARE_ETHERNET: u8 = 1;
const ETHERNET_ADDRESS_BYTES: u8 = 6;
const REQUEST_BROADCAST_REPLY: u16 = 1 << 15;
const MESSAGE_BYTES: usize = 300;

// Option tags from RFC 2132, sections 3 and 9. Names are shared by the
// parser, writer, and parameter-request list so their wire values stay visible.
mod option {
    pub(super) const PAD: u8 = 0;
    pub(super) const SUBNET_MASK: u8 = 1;
    pub(super) const ROUTER: u8 = 3;
    pub(super) const DNS_SERVER: u8 = 6;
    pub(super) const HOST_NAME: u8 = 12;
    pub(super) const REQUESTED_ADDRESS: u8 = 50;
    pub(super) const LEASE_SECONDS: u8 = 51;
    pub(super) const MESSAGE_TYPE: u8 = 53;
    pub(super) const SERVER_IDENTIFIER: u8 = 54;
    pub(super) const PARAMETER_REQUEST_LIST: u8 = 55;
    pub(super) const RENEWAL_SECONDS: u8 = 58;
    pub(super) const REBINDING_SECONDS: u8 = 59;
    pub(super) const CLIENT_IDENTIFIER: u8 = 61;
    pub(super) const END: u8 = 255;
}

const BOOTP_FIXED_LEN: usize = 236;
const OPTIONS_START: usize = 240;
const MAGIC_COOKIE: [u8; 4] = [99, 130, 83, 99];

pub(crate) enum DhcpReply {
    Offer(DhcpOffer),
    Ack(DhcpLease),
    Nak { server: [u8; 4] },
}

#[derive(Clone, Copy)]
pub struct DhcpOffer {
    pub address: [u8; 4],
    pub server: [u8; 4],
}

#[derive(Clone, Copy)]
pub struct DhcpLease {
    address: [u8; 4],
    pub server: [u8; 4],
    pub subnet_mask: [u8; 4],
    pub gateway: [u8; 4],
    pub dns: [u8; 4],
    pub lease_seconds: u32,
    renewal_seconds: u32,
    rebinding_seconds: u32,
}

impl DhcpLease {
    /// Resolve an ACK address, using the current address when yiaddr is zero.
    pub fn address(&self, current: [u8; 4]) -> Option<[u8; 4]> {
        let address = if self.address == [0; 4] {
            current
        } else {
            self.address
        };
        usable_address(address).then_some(address)
    }

    /// Return the renewal and rebinding delays in seconds from the ACK.
    pub(crate) fn renewal_delays(&self) -> (u64, u64) {
        if 0 < self.renewal_seconds
            && self.renewal_seconds < self.rebinding_seconds
            && self.rebinding_seconds < self.lease_seconds
        {
            return (self.renewal_seconds.into(), self.rebinding_seconds.into());
        }
        // RFC 2131 defaults. Keep a one-second minimum for short leases.
        let duration = u64::from(self.lease_seconds);
        let renewal = (duration / 2).max(1);
        let rebinding = (duration * 7 / 8).max(renewal);
        (renewal, rebinding)
    }
}

pub(crate) struct DhcpClient {
    mac: [u8; 6],
    transaction_id: u32,
}

impl DhcpClient {
    pub const fn new(mac: [u8; 6], transaction_id: u32) -> Self {
        Self {
            mac,
            transaction_id,
        }
    }

    pub fn discover(&self) -> [u8; MESSAGE_BYTES] {
        self.message(DISCOVER, None, None)
    }

    pub fn request(&self, offer: DhcpOffer) -> [u8; MESSAGE_BYTES] {
        self.message(REQUEST, Some(offer), None)
    }

    /// Renewal uses ciaddr and omits requested-address and server options.
    pub(crate) fn renewal(&self, address: [u8; 4]) -> [u8; MESSAGE_BYTES] {
        self.message(REQUEST, None, Some(address))
    }

    pub fn restart(&mut self) {
        self.transaction_id = self.transaction_id.wrapping_add(1);
    }

    pub(crate) fn parse_reply(&self, bytes: &[u8]) -> Option<DhcpReply> {
        if bytes.len() <= OPTIONS_START
            || bytes[0] != BOOTP_REPLY
            || bytes[1] != HARDWARE_ETHERNET
            || bytes[2] != ETHERNET_ADDRESS_BYTES
            || bytes[4..8] != self.transaction_id.to_be_bytes()
            || bytes[28..34] != self.mac
            || bytes[BOOTP_FIXED_LEN..OPTIONS_START] != MAGIC_COOKIE
        {
            return None;
        }

        let mut message_type = 0;
        let mut lease = DhcpLease {
            address: bytes[16..20].try_into().ok()?,
            server: bytes[20..24].try_into().ok()?,
            subnet_mask: [0; 4],
            gateway: [0; 4],
            dns: [0; 4],
            lease_seconds: 0,
            renewal_seconds: 0,
            rebinding_seconds: 0,
        };
        let mut offset = OPTIONS_START;
        while offset < bytes.len() {
            let code = bytes[offset];
            offset += 1;
            if code == option::END {
                break;
            }
            if code == option::PAD {
                continue;
            }
            let length = *bytes.get(offset)? as usize;
            offset += 1;
            let value = bytes.get(offset..offset.checked_add(length)?)?;
            match (code, length) {
                (option::MESSAGE_TYPE, 1) => message_type = value[0],
                (option::SERVER_IDENTIFIER, 4) => lease.server.copy_from_slice(value),
                (option::SUBNET_MASK, 4) => lease.subnet_mask.copy_from_slice(value),
                (option::ROUTER, n) if n >= 4 && n % 4 == 0 => {
                    lease.gateway.copy_from_slice(&value[..4])
                }
                (option::DNS_SERVER, n) if n >= 4 && n % 4 == 0 => {
                    lease.dns.copy_from_slice(&value[..4])
                }
                (option::LEASE_SECONDS, 4) => {
                    lease.lease_seconds = u32::from_be_bytes(value.try_into().ok()?)
                }
                (option::RENEWAL_SECONDS, 4) => {
                    lease.renewal_seconds = u32::from_be_bytes(value.try_into().ok()?)
                }
                (option::REBINDING_SECONDS, 4) => {
                    lease.rebinding_seconds = u32::from_be_bytes(value.try_into().ok()?)
                }
                _ => {}
            }
            offset += length;
        }
        match message_type {
            OFFER if usable_address(lease.address) && usable_address(lease.server) => {
                Some(DhcpReply::Offer(DhcpOffer {
                    address: lease.address,
                    server: lease.server,
                }))
            }
            ACK if lease.lease_seconds > 0 => Some(DhcpReply::Ack(lease)),
            NAK => Some(DhcpReply::Nak {
                server: lease.server,
            }),
            _ => None,
        }
    }

    fn message(
        &self,
        message_type: u8,
        offer: Option<DhcpOffer>,
        client_address: Option<[u8; 4]>,
    ) -> [u8; MESSAGE_BYTES] {
        let mut out = [0; MESSAGE_BYTES];
        out[0] = BOOTP_REQUEST;
        out[1] = HARDWARE_ETHERNET;
        out[2] = ETHERNET_ADDRESS_BYTES;
        out[4..8].copy_from_slice(&self.transaction_id.to_be_bytes());
        if let Some(address) = client_address {
            out[12..16].copy_from_slice(&address);
        } else {
            out[10..12].copy_from_slice(&REQUEST_BROADCAST_REPLY.to_be_bytes());
        }
        out[28..34].copy_from_slice(&self.mac);
        out[BOOTP_FIXED_LEN..OPTIONS_START].copy_from_slice(&MAGIC_COOKIE);

        let mut offset = OPTIONS_START;
        write_option(&mut out, &mut offset, option::MESSAGE_TYPE, &[message_type]);
        if let Some(offer) = offer {
            write_option(
                &mut out,
                &mut offset,
                option::REQUESTED_ADDRESS,
                &offer.address,
            );
            write_option(
                &mut out,
                &mut offset,
                option::SERVER_IDENTIFIER,
                &offer.server,
            );
        }
        write_option(
            &mut out,
            &mut offset,
            option::PARAMETER_REQUEST_LIST,
            &[
                option::SUBNET_MASK,
                option::ROUTER,
                option::DNS_SERVER,
                option::LEASE_SECONDS,
                option::SERVER_IDENTIFIER,
                option::RENEWAL_SECONDS,
                option::REBINDING_SECONDS,
            ],
        );
        write_option(&mut out, &mut offset, option::HOST_NAME, b"gabix-pi2");
        // Client identifier: one hardware-type byte, then our six-byte MAC.
        let mut identity = [HARDWARE_ETHERNET; 1 + ETHERNET_ADDRESS_BYTES as usize];
        identity[1..].copy_from_slice(&self.mac);
        write_option(&mut out, &mut offset, option::CLIENT_IDENTIFIER, &identity);
        out[offset] = option::END;
        out
    }
}

fn write_option(out: &mut [u8; MESSAGE_BYTES], offset: &mut usize, code: u8, value: &[u8]) {
    let end = *offset + 2 + value.len();
    out[*offset] = code;
    out[*offset + 1] = value.len() as u8;
    out[*offset + 2..end].copy_from_slice(value);
    *offset = end;
}

fn usable_address(address: [u8; 4]) -> bool {
    const FIRST_MULTICAST_OCTET: u8 = 224;
    const LOOPBACK_OCTET: u8 = 127;
    address[0] != 0 && address[0] < FIRST_MULTICAST_OCTET && address[0] != LOOPBACK_OCTET
}
