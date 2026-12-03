//! Network-device ownership and Ethernet protocol dispatch.

use crate::drivers::FrameDevice;
use crate::net;
use crate::net::arp::{self, ArpPacket, ARP_PACKET_LEN, OPER_REQUEST};
use crate::net::ethernet::{EthernetHeader, ETHERNET_HEADER_LEN, ETHERTYPE_ARP, ETHERTYPE_IPV4};
use crate::net::ipv4::{Ipv4Header, IPV4_HEADER_LEN};
use crate::net::socket::Endpoint;
use crate::net::tcp::Outbound;
use crate::net::udp::{self, UdpDatagram};
use crate::println;
use alloc::boxed::Box;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

const ETHERNET_MTU: usize = 1500;
const UNREGISTERED_NET_TASK: u64 = u64::MAX;
// Counts cache-check/halt iterations, not elapsed milliseconds. Any interrupt
// can wake HLT, and task scheduling can delay the next iteration.
const ARP_WAIT_ITERATIONS: u32 = 500;
const IPV4_LIMITED_BROADCAST: [u8; 4] = [255; 4];
const ETHERNET_BROADCAST: [u8; 6] = [0xff; 6];

struct NetDevice {
    inner: Box<dyn FrameDevice>,
}

lazy_static::lazy_static! {
    static ref NET_DEVICE: spin::Mutex<Option<NetDevice>> = spin::Mutex::new(None);
}

pub(crate) fn start(device: impl FrameDevice + 'static) {
    let mac = device.mac_address();
    *NET_DEVICE.lock() = Some(NetDevice {
        inner: Box::new(device),
    });
    println!(
        "[net] device installed mac={:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
        mac[0], mac[1], mac[2], mac[3], mac[4], mac[5]
    );
    let pid = crate::task::spawn("net-rx", network_task);
    crate::task::block(pid);
    NET_TASK_PID.store(pid.as_u64(), Ordering::Release);
}

pub(crate) fn mac_address() -> Option<[u8; 6]> {
    with_net_device(|device| device.mac())
}

/// Transmit a TCP segment from syscall context.
pub(crate) fn send_tcp(outbound: Outbound) -> bool {
    if !wait_for_arp(next_hop_for(outbound.dst_ip)) {
        return false;
    }
    with_net_device(|device| device.send_tcp(&outbound))
        .flatten()
        .is_some()
}

/// Transmit a UDP datagram from syscall context.
pub(crate) fn send_udp(dst: Endpoint, src_port: u16, payload: &[u8]) -> bool {
    if dst.ip != IPV4_LIMITED_BROADCAST && !wait_for_arp(next_hop_for(dst.ip)) {
        return false;
    }
    with_net_device(|device| device.send_udp(dst, src_port, payload))
        .flatten()
        .is_some()
}

/// Send one request, release NET_DEVICE, then recheck the ARP cache after
/// interrupt wakeups. The enabled network task must receive the reply. The
/// 100 Hz timer provides wakeups, but scheduling and other interrupts make
/// ARP_WAIT_ITERATIONS an iteration limit rather than an elapsed-time deadline.
/// A cache-miss path enables interrupts before returning; it does not restore
/// the caller's previous interrupt state.
fn wait_for_arp(ip: [u8; 4]) -> bool {
    if arp::lookup(ip).is_some() {
        return true;
    }

    println!(
        "[arp] syscall path miss: asking for {}.{}.{}.{}",
        ip[0], ip[1], ip[2], ip[3]
    );
    let _ = with_net_device(|device| device.send_arp_request(ip));

    for _ in 0..ARP_WAIT_ITERATIONS {
        crate::arch::interrupts::disable();
        if let Some(mac) = arp::lookup(ip) {
            crate::arch::interrupts::enable();
            println!(
                "[arp] {}.{}.{}.{} is at {:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
                ip[0], ip[1], ip[2], ip[3], mac[0], mac[1], mac[2], mac[3], mac[4], mac[5]
            );
            return true;
        }
        crate::arch::interrupts::enable_and_hlt();
    }

    println!(
        "[arp] syscall path resolve timed out for {}.{}.{}.{}",
        ip[0], ip[1], ip[2], ip[3]
    );
    false
}

/// Run f while holding the device's plain spinlock. The callback must not
/// reacquire this lock. Contended acquisition needs a scheduling context in
/// which the current owner can resume; this helper does not disable interrupts.
fn with_net_device<R>(f: impl FnOnce(&mut NetDevice) -> R) -> Option<R> {
    NET_DEVICE.lock().as_mut().map(f)
}

/// PID of the deferred network task, registered at spawn time. The RX
/// interrupt reads this to know which task to wake. `u64::MAX` means "no
/// network task exists". The ISR handles that by skipping the wake.
static NET_TASK_PID: AtomicU64 = AtomicU64::new(UNREGISTERED_NET_TASK);
static NET_TASK_ENABLED: AtomicBool = AtomicBool::new(false);

/// Deferred receive service. Try to acquire the device, process frames until
/// poll_rx returns false, check TCP retransmission, then mark this task Blocked.
/// Contention leaves it runnable so the next scheduling turn can retry.
///
/// The RX handler and timer wake this task when enabled. The outer drain/block
/// section disables interrupts, but dispatched replies can call transmit; a
/// driver may enable interrupts while waiting. This outer section alone is
/// therefore insufficient to prove the whole receive path atomic.
unsafe extern "C" fn network_task() {
    println!("[net] deferred RX task started");
    loop {
        crate::arch::interrupts::without_interrupts(|| {
            if with_available_net_device(|device| {
                while device.poll_rx() {}
                if let Some(outbound) = crate::net::tcp::poll_retransmit(crate::arch::timer_ticks())
                {
                    let _ = device.send_tcp(&outbound);
                }
            })
            .is_some()
            {
                crate::task::block_current();
            }
        });
        crate::task::yield_now();
    }
}

/// Try one lock acquisition and return None if busy or no device is installed.
/// The callback runs with exclusive device access. Its own operations may wait;
/// try_lock only bounds the acquisition step, not the callback's runtime.
fn with_available_net_device<R>(f: impl FnOnce(&mut NetDevice) -> R) -> Option<R> {
    NET_DEVICE
        .try_lock()
        .and_then(|mut guard| guard.as_mut().map(f))
}

/// Enable wakeups once the receive task has registered.
pub(crate) fn enable_receive() {
    let raw = NET_TASK_PID.load(Ordering::Acquire);
    if raw != UNREGISTERED_NET_TASK {
        NET_TASK_ENABLED.store(true, Ordering::Release);
        crate::task::wake(crate::process::Pid::from_raw(raw));
    }
}

pub(crate) fn wake_receive() {
    if NET_TASK_ENABLED.load(Ordering::Acquire) {
        let raw = NET_TASK_PID.load(Ordering::Acquire);
        if raw != UNREGISTERED_NET_TASK {
            crate::task::wake(crate::process::Pid::from_raw(raw));
        }
    }
}

impl NetDevice {
    /// Dispatch one frame with a valid Ethernet header. A short frame stops
    /// this drain pass, as does an empty driver queue.
    fn poll_rx(&mut self) -> bool {
        let Some(frame) = self.inner.receive() else {
            return false;
        };
        let bytes = frame.bytes();
        let Some(header) = EthernetHeader::parse(bytes) else {
            println!("[net] RX dropped short Ethernet frame len={}", bytes.len());
            return false;
        };
        let payload_len = (bytes.len() - ETHERNET_HEADER_LEN).min(ETHERNET_MTU);
        let payload = &bytes[ETHERNET_HEADER_LEN..ETHERNET_HEADER_LEN + payload_len];

        println!(
            "[net] RX ethertype=0x{:04x} src={:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x} dst={:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x} payload_len={}",
            header.ethertype,
            header.src[0],
            header.src[1],
            header.src[2],
            header.src[3],
            header.src[4],
            header.src[5],
            header.dst[0],
            header.dst[1],
            header.dst[2],
            header.dst[3],
            header.dst[4],
            header.dst[5],
            payload_len
        );
        match header.ethertype {
            ETHERTYPE_ARP => self.handle_arp_frame(payload),
            ETHERTYPE_IPV4 => self.handle_ipv4_frame(payload),
            _ => {}
        }
        true
    }

    fn handle_ipv4_frame(&mut self, packet: &[u8]) {
        let Some(header) = Ipv4Header::parse(packet) else {
            return;
        };
        if !net::accepts_destination(header.dst_ip) {
            println!(
                "[ip] dropped frame for {}.{}.{}.{}",
                header.dst_ip[0], header.dst_ip[1], header.dst_ip[2], header.dst_ip[3]
            );
            return;
        }

        println!(
            "[ip] rx proto={} src={}.{}.{}.{} dst={}.{}.{}.{} len={}",
            header.protocol,
            header.src_ip[0],
            header.src_ip[1],
            header.src_ip[2],
            header.src_ip[3],
            header.dst_ip[0],
            header.dst_ip[1],
            header.dst_ip[2],
            header.dst_ip[3],
            header.total_len
        );

        let payload = &packet[IPV4_HEADER_LEN..header.total_len as usize];
        match header.protocol {
            net::ipv4::PROTOCOL_TCP => {
                if let Some(reply) = net::tcp::receive(header.src_ip, header.dst_ip, payload) {
                    let _ = self.send_tcp(&reply);
                }
            }
            net::ipv4::PROTOCOL_UDP => Self::deliver_udp(&header, payload),
            net::ipv4::PROTOCOL_ICMP => self.handle_icmp(&header, payload),
            _ => {}
        }
    }

    fn send_tcp(&mut self, outbound: &Outbound) -> Option<()> {
        self.send_ipv4_packet(net::ipv4::PROTOCOL_TCP, outbound.dst_ip, &outbound.bytes)
    }

    /// Build and send one UDP datagram through the IPv4 and Ethernet paths.
    fn send_udp(&mut self, dst: Endpoint, src_port: u16, payload: &[u8]) -> Option<()> {
        let mut datagram = [0u8; ETHERNET_MTU - IPV4_HEADER_LEN];
        let datagram_len = udp::write_datagram(
            &mut datagram,
            net::source_ip(),
            dst.ip,
            src_port,
            dst.port,
            payload,
        )?;
        self.send_ipv4_packet(net::ipv4::PROTOCOL_UDP, dst.ip, &datagram[..datagram_len])
    }

    fn handle_icmp(&mut self, header: &Ipv4Header, payload: &[u8]) {
        let Some(request) = net::icmp::EchoMessage::parse(payload) else {
            return;
        };
        if request.message_type != net::icmp::ECHO_REQUEST || request.code != net::icmp::ECHO_CODE {
            return;
        }

        let mut reply = [0u8; ETHERNET_MTU - IPV4_HEADER_LEN];
        let reply_len = net::icmp::write_echo_reply(
            &mut reply,
            request.identifier,
            request.sequence,
            request.payload,
        )
        .expect("maximum IPv4 payload fits in an Ethernet frame");
        if self
            .send_ipv4_packet(net::ipv4::PROTOCOL_ICMP, header.src_ip, &reply[..reply_len])
            .is_some()
        {
            println!(
                "[icmp] echoed request id=0x{:04x} seq={} to {}.{}.{}.{}",
                request.identifier,
                request.sequence,
                header.src_ip[0],
                header.src_ip[1],
                header.src_ip[2],
                header.src_ip[3]
            );
        }
    }

    /// Build a fixed-header IPv4 frame after a cache-only next-hop lookup.
    /// A missing neighbor triggers ARP and returns None without sending the
    /// IP packet. Some(()) means the frame was handed to send_frame, which
    /// currently discards the driver's transmit result.
    fn send_ipv4_packet(&mut self, protocol: u8, dst_ip: [u8; 4], payload: &[u8]) -> Option<()> {
        assert!(
            payload.len() <= ETHERNET_MTU - IPV4_HEADER_LEN,
            "IPv4 payload {} exceeds Ethernet MTU room {}",
            payload.len(),
            ETHERNET_MTU - IPV4_HEADER_LEN
        );

        let broadcast = dst_ip == IPV4_LIMITED_BROADCAST;
        let next_hop_ip = next_hop_for(dst_ip);
        // The syscall path resolves ARP before locking the device. Sleeping
        // here would deadlock: the network task needs this
        // same device lock to deliver the ARP reply we're waiting for.
        // On a miss, send an ARP request to prime the cache and drop the
        // packet — the caller's retry or the next packet gets through.
        let next_hop_mac = if broadcast {
            ETHERNET_BROADCAST
        } else if let Some(mac) = arp::lookup(next_hop_ip) {
            mac
        } else {
            println!(
                "[arp] no cache entry for next hop {}.{}.{}.{} — priming and dropping packet",
                next_hop_ip[0], next_hop_ip[1], next_hop_ip[2], next_hop_ip[3]
            );
            self.send_arp_request(next_hop_ip);
            return None;
        };
        let source_ip = net::source_ip();
        let ip_header = Ipv4Header::build(protocol, source_ip, dst_ip, payload.len());

        let ethernet_header = EthernetHeader {
            dst: next_hop_mac,
            src: self.mac(),
            ethertype: ETHERTYPE_IPV4,
        };

        let frame_len = ETHERNET_HEADER_LEN + IPV4_HEADER_LEN + payload.len();
        let mut frame = [0u8; ETHERNET_HEADER_LEN + ETHERNET_MTU];
        frame[0..ETHERNET_HEADER_LEN].copy_from_slice(&ethernet_header.to_bytes());
        frame[ETHERNET_HEADER_LEN..ETHERNET_HEADER_LEN + IPV4_HEADER_LEN]
            .copy_from_slice(&ip_header);
        frame[ETHERNET_HEADER_LEN + IPV4_HEADER_LEN..frame_len].copy_from_slice(payload);

        self.send_frame(&frame[..frame_len]);
        println!(
            "[ip] tx proto={} src={}.{}.{}.{} dst={}.{}.{}.{} len={} next-hop={}.{}.{}.{} ({:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x})",
            protocol,
            source_ip[0], source_ip[1], source_ip[2], source_ip[3],
            dst_ip[0],
            dst_ip[1],
            dst_ip[2],
            dst_ip[3],
            IPV4_HEADER_LEN + payload.len(),
            next_hop_ip[0],
            next_hop_ip[1],
            next_hop_ip[2],
            next_hop_ip[3],
            next_hop_mac[0],
            next_hop_mac[1],
            next_hop_mac[2],
            next_hop_mac[3],
            next_hop_mac[4],
            next_hop_mac[5]
        );

        Some(())
    }

    fn send_arp_request(&mut self, target_ip: [u8; 4]) {
        let packet = ArpPacket::request(self.mac(), net::source_ip(), target_ip);
        self.send_arp_packet(ETHERNET_BROADCAST, packet);
    }

    fn handle_arp_frame(&mut self, payload: &[u8]) {
        let Some(packet) = ArpPacket::parse(payload) else {
            return;
        };
        if !packet.is_ipv4_over_ethernet() {
            println!("[arp] dropped unsupported ARP packet");
            return;
        }

        arp::merge(&packet);
        println!(
            "[arp] learned {}.{}.{}.{} -> {:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
            packet.spa[0],
            packet.spa[1],
            packet.spa[2],
            packet.spa[3],
            packet.sha[0],
            packet.sha[1],
            packet.sha[2],
            packet.sha[3],
            packet.sha[4],
            packet.sha[5]
        );

        if packet.oper == OPER_REQUEST
            && net::config()
                .map(|c| packet.tpa == c.address)
                .unwrap_or(false)
        {
            self.send_arp_reply(&packet);
        }
    }

    fn send_arp_reply(&mut self, request: &ArpPacket) {
        let reply = ArpPacket::reply_to(request, self.mac(), net::source_ip());
        self.send_arp_packet(request.sha, reply);
        println!(
            "[arp] replied: {}.{}.{}.{} is at {:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
            net::source_ip()[0],
            net::source_ip()[1],
            net::source_ip()[2],
            net::source_ip()[3],
            self.mac()[0],
            self.mac()[1],
            self.mac()[2],
            self.mac()[3],
            self.mac()[4],
            self.mac()[5]
        );
    }

    fn send_arp_packet(&mut self, dst_mac: [u8; 6], packet: ArpPacket) {
        let header = EthernetHeader {
            dst: dst_mac,
            src: self.mac(),
            ethertype: ETHERTYPE_ARP,
        };
        let mut frame = [0u8; ETHERNET_HEADER_LEN + ARP_PACKET_LEN];
        frame[0..ETHERNET_HEADER_LEN].copy_from_slice(&header.to_bytes());
        frame[ETHERNET_HEADER_LEN..].copy_from_slice(&packet.to_bytes());

        self.send_frame(&frame);
        println!("[net] TX broadcast frame sent, {} bytes", frame.len());
    }

    fn mac(&self) -> [u8; 6] {
        self.inner.mac_address()
    }

    /// Submit a frame and ignore the driver's completion status.
    fn send_frame(&mut self, eth_frame: &[u8]) {
        self.inner.transmit(eth_frame);
    }

    fn deliver_udp(ip: &Ipv4Header, payload: &[u8]) {
        let Some(datagram) = UdpDatagram::parse(payload, ip.src_ip, ip.dst_ip) else {
            println!("[udp] dropped malformed datagram");
            return;
        };
        println!(
            "[udp] rx src={}.{}.{}.{}:{} dst={}.{}.{}.{}:{} len={} payload_len={} checksum ok",
            ip.src_ip[0],
            ip.src_ip[1],
            ip.src_ip[2],
            ip.src_ip[3],
            datagram.header.src_port,
            ip.dst_ip[0],
            ip.dst_ip[1],
            ip.dst_ip[2],
            ip.dst_ip[3],
            datagram.header.dst_port,
            datagram.header.length,
            datagram.payload.len()
        );
        net::socket::deliver(
            datagram.header.dst_port,
            Endpoint {
                ip: ip.src_ip,
                port: datagram.header.src_port,
            },
            datagram.payload,
        );
    }
}

fn next_hop_for(dst_ip: [u8; 4]) -> [u8; 4] {
    let config = net::config();
    if let Some(value) = config {
        if dst_ip[0] & value.subnet_mask[0] == value.address[0] & value.subnet_mask[0]
            && dst_ip[1] & value.subnet_mask[1] == value.address[1] & value.subnet_mask[1]
            && dst_ip[2] & value.subnet_mask[2] == value.address[2] & value.subnet_mask[2]
            && dst_ip[3] & value.subnet_mask[3] == value.address[3] & value.subnet_mask[3]
        {
            dst_ip
        } else {
            value.gateway
        }
    } else {
        dst_ip
    }
}
