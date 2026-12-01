//! Passive TCP connection with one outstanding segment. The caller supplies the clock and frame transport.
use crate::net::ethernet::{EthernetHeader, ETHERNET_HEADER_LEN, ETHERTYPE_IPV4};
use crate::net::ipv4::{Ipv4Header, IPV4_HEADER_LEN};
use crate::net::stack::MAX_FRAME_LEN;
use crate::net::tcp::*;
use alloc::collections::VecDeque;
use alloc::vec::Vec;

pub const RX_CAPACITY: usize = 4096;
pub const MAX_SEND: usize = 536; // Default IPv4 TCP MSS without negotiated options.
const RETRY_MS: u64 = 1000;
const RETRY_LIMIT: u8 = 8;
const TCP_OFFSET: usize = ETHERNET_HEADER_LEN + IPV4_HEADER_LEN;

struct PendingSegment {
    sequence: u32,
    flags: u8,
    bytes: Vec<u8>,
    due: u64,
    attempts: u8,
}

pub struct TcpConnection {
    endpoints: Endpoints,
    mac: [u8; 6],
    send_next: u32,
    recv_next: u32,
    window: usize,
    flight: Option<PendingSegment>,
    established: bool,
    received_fin: bool,
    ack_due: bool,
    received: VecDeque<u8>,
}

impl TcpConnection {
    pub fn passive(endpoints: Endpoints, mac: [u8; 6], send_next: u32, syn: TcpHeader) -> Self {
        let mut connection = Self {
            endpoints,
            mac,
            send_next,
            recv_next: syn.sequence.wrapping_add(1),
            window: syn.window as usize,
            flight: None,
            established: false,
            received_fin: false,
            ack_due: false,
            received: VecDeque::new(),
        };
        connection.queue(FLAG_SYN, &[]);
        connection
    }
    pub fn endpoints(&self) -> Endpoints {
        self.endpoints
    }
    pub fn established(&self) -> bool {
        self.established
    }
    pub fn next_sequence(&self) -> u32 {
        self.recv_next
    }
    pub fn idle(&self) -> bool {
        self.flight.is_none()
    }
    pub fn writable(&self) -> usize {
        if self.idle() {
            self.window
        } else {
            0
        }
    }
    pub fn repeat_syn(&mut self, sequence: u32) {
        if !self.established && sequence.wrapping_add(1) == self.recv_next {
            if let Some(pending) = self.flight.as_mut() {
                pending.due = 0;
            }
        }
    }
    pub fn read(&mut self, destination: &mut [u8]) -> Option<usize> {
        if self.received.is_empty() {
            return self.received_fin.then_some(0);
        }
        let count = destination.len().min(self.received.len());
        for (out, byte) in destination.iter_mut().zip(self.received.drain(..count)) {
            *out = byte;
        }
        self.ack_due = true;
        Some(count)
    }

    pub fn queue(&mut self, flags: u8, bytes: &[u8]) {
        let sequence = self.send_next;
        let control = u32::from(flags & (FLAG_SYN | FLAG_FIN) != 0);
        self.send_next = sequence.wrapping_add(bytes.len() as u32 + control);
        self.flight = Some(PendingSegment {
            sequence,
            flags: flags | FLAG_ACK,
            bytes: bytes.to_vec(),
            due: 0,
            attempts: 0,
        });
    }

    pub fn receive(&mut self, segment: TcpSegment<'_>) {
        let header = segment.header;
        if header.sequence != self.recv_next {
            self.ack_due = true;
            return;
        }
        if header.flags & FLAG_ACK == 0 {
            return;
        }
        // One outstanding segment. ACKs outside its range cannot advance the stream.
        if header.acknowledgment == self.send_next {
            self.flight = None;
            self.established = true;
        } else if let Some(pending) = self.flight.as_mut() {
            let advance = header.acknowledgment.wrapping_sub(pending.sequence) as usize;
            if !self.established || advance > pending.bytes.len() {
                return;
            }
            pending.bytes.drain(..advance);
            pending.sequence = header.acknowledgment;
        } else {
            return;
        }
        self.window = header.window as usize;
        if segment.payload.is_empty() && header.flags & FLAG_FIN == 0 {
            return;
        }
        self.ack_due = true;
        if self.received_fin {
            return;
        }
        let n = segment.payload.len().min(RX_CAPACITY - self.received.len());
        self.received.extend(&segment.payload[..n]);
        self.recv_next = self.recv_next.wrapping_add(n as u32);
        if n == segment.payload.len() && header.flags & FLAG_FIN != 0 {
            self.recv_next = self.recv_next.wrapping_add(1);
            self.received_fin = true;
        }
    }

    /// Submit the pending data or ACK. The transport returns whether it sent the
    /// frame, or None when it deliberately withholds a frame for loss testing.
    /// A false return from this method means the retry limit was reached.
    pub fn transmit(
        &mut self,
        local_mac: [u8; 6],
        now: u64,
        submit: impl FnOnce(&[u8], u32, &[u8], u8) -> Option<bool>,
    ) -> bool {
        let retry = self
            .flight
            .as_ref()
            .is_some_and(|pending| now >= pending.due);
        if !retry && !self.ack_due {
            return true;
        }
        let (sequence, flags, data, _attempt) = if retry {
            let pending = self.flight.as_mut().unwrap();
            if pending.attempts == RETRY_LIMIT {
                return false;
            }
            pending.attempts += 1;
            pending.due = now + RETRY_MS;
            (
                pending.sequence,
                pending.flags,
                pending.bytes.as_slice(),
                pending.attempts,
            )
        } else {
            (self.send_next, FLAG_ACK, &[][..], 0)
        };
        let mut frame = [0; MAX_FRAME_LEN];
        let size = write_segment_with_window(
            &mut frame[TCP_OFFSET..],
            self.endpoints,
            sequence,
            self.recv_next,
            flags,
            data,
            (RX_CAPACITY - self.received.len()) as u16,
        )
        .unwrap();
        frame[..ETHERNET_HEADER_LEN].copy_from_slice(
            &EthernetHeader {
                dst: self.mac,
                src: local_mac,
                ethertype: ETHERTYPE_IPV4,
            }
            .to_bytes(),
        );
        frame[ETHERNET_HEADER_LEN..TCP_OFFSET].copy_from_slice(&Ipv4Header::build(
            PROTOCOL_TCP,
            self.endpoints.local_ip,
            self.endpoints.remote_ip,
            size,
        ));
        if let Some(sent) = submit(&frame[..TCP_OFFSET + size], sequence, data, _attempt) {
            self.ack_due = !sent;
        }
        true
    }
}
