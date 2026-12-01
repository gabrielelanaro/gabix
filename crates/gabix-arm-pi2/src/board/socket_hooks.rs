//! One passive IPv4 stream for the single foreground ELF. All access runs on
//! core 0 in foreground/SVC context. IRQ handlers never enter the network stack.
use gabix_kernel::device::FrameDevice;
use gabix_kernel::net::ethernet::{EthernetHeader, ETHERNET_HEADER_LEN, ETHERTYPE_IPV4};
use gabix_kernel::net::ipv4::{Ipv4Header, IPV4_HEADER_LEN};
use gabix_kernel::net::tcp::*;
use gabix_kernel::net::tcp_connection::{TcpConnection, MAX_SEND, RX_CAPACITY};

// The foreground ELF has one listener and one accepted stream. These use the
// existing Gabix socket syscall numbers and sockaddr_in layout.
const SYS_READ: u32 = 0;
const SYS_WRITE: u32 = 1;
const SYS_CLOSE: u32 = 3;
const SYS_SOCKET: u32 = 41;
const SYS_ACCEPT: u32 = 43;
const SYS_BIND: u32 = 49;
const SYS_LISTEN: u32 = 50;
const AF_INET: u32 = 2;
const SOCK_STREAM: u32 = 1;
const LISTENER: u32 = 3;
const STREAM: u32 = 4;
const ERROR: u32 = u32::MAX;
struct Peer {
    tcp: TcpConnection,
    accepted: bool,
    #[cfg(feature = "pi-frame-loss-test")]
    loss: FrameLoss,
}

// Physical-test build only. Withhold the first segment of frame two once,
// leaving its normal TCP retransmission timer and queued payload intact.
#[cfg(feature = "pi-frame-loss-test")]
#[derive(Default)]
struct FrameLoss {
    sent: usize,
    dropped: Option<u32>,
    retried: bool,
}

#[derive(Default)]
struct Sockets {
    allocated: bool,
    listening: bool,
    port: u16,
    peer: Option<Peer>,
}

static mut SOCKETS: Sockets = Sockets {
    allocated: false,
    listening: false,
    port: 0,
    peer: None,
};
// Each borrow ends before calling poll_ethernet_and_reply, which can re-enter
// receive/flush. Only the foreground program can own descriptors 3 and 4.
fn sockets<T>(operation: impl FnOnce(&mut Sockets) -> T) -> T {
    unsafe { operation(&mut *core::ptr::addr_of_mut!(SOCKETS)) }
}

pub fn reset() {
    sockets(|sockets_state| *sockets_state = Sockets::default());
}

pub fn receive(local_ip: [u8; 4], local_mac: [u8; 6], frame: &[u8]) {
    let Some(eth) = EthernetHeader::parse(frame) else {
        return;
    };
    if eth.ethertype != ETHERTYPE_IPV4 || eth.dst != local_mac || local_ip == [0; 4] {
        return;
    }
    let packet = &frame[ETHERNET_HEADER_LEN..];
    let Some(ip) = Ipv4Header::parse(packet) else {
        return;
    };
    if ip.protocol != PROTOCOL_TCP || ip.dst_ip != local_ip {
        return;
    }
    let Some(segment) = TcpSegment::parse(
        &packet[IPV4_HEADER_LEN..ip.total_len as usize],
        ip.src_ip,
        ip.dst_ip,
    ) else {
        return;
    };
    let header = segment.header;
    sockets(|sockets_state| {
        if let Some(peer) = sockets_state.peer.as_mut() {
            if peer.tcp.endpoints().local_port != header.dst_port
                || peer.tcp.endpoints().remote_port != header.src_port
                || peer.tcp.endpoints().remote_ip != ip.src_ip
            {
                return;
            }
            if header.flags & FLAG_RST != 0 {
                if header.sequence == peer.tcp.next_sequence() {
                    sockets_state.peer = None;
                }
            } else if header.flags & FLAG_SYN != 0 {
                peer.tcp.repeat_syn(header.sequence);
            } else {
                peer.tcp.receive(segment);
            }
        } else if sockets_state.listening
            && header.dst_port == sockets_state.port
            && header.flags & (FLAG_SYN | FLAG_RST | FLAG_ACK | FLAG_FIN) == FLAG_SYN
        {
            let endpoints = Endpoints {
                local_ip,
                remote_ip: ip.src_ip,
                local_port: sockets_state.port,
                remote_port: header.src_port,
            };
            let initial = (crate::drivers::timer::uptime_millis() as u32).wrapping_mul(1103515245);
            let peer = Peer {
                tcp: TcpConnection::passive(endpoints, eth.src, initial, header),
                accepted: false,
                #[cfg(feature = "pi-frame-loss-test")]
                loss: FrameLoss::default(),
            };
            sockets_state.peer = Some(peer);
        }
    });
}

#[cfg(feature = "pi-frame-loss-test")]
impl FrameLoss {
    fn submit(
        &mut self,
        device: &mut impl FrameDevice,
        port: u16,
        frame: &[u8],
        sequence: u32,
        data: &[u8],
        _attempt: u8,
    ) -> Option<bool> {
        if port == 18081 && _attempt > 0 && !data.is_empty() {
            if _attempt == 1 {
                if self.sent == crate::drivers::gpu::vc4_v3d::FRAME_BYTES && self.dropped.is_none()
                {
                    self.dropped = Some(sequence);
                    crate::diagnostics::journal::event(format_args!(
                        "frame drop {} {} {:08x}",
                        sequence,
                        data.len(),
                        gabix_kernel::boot_record::crc32(data)
                    ));
                    return None;
                }
                self.sent += data.len();
            }
        }
        let sent = device.transmit(frame);
        if _attempt > 0 && sent && self.dropped == Some(sequence) && !self.retried {
            self.retried = true;
            crate::diagnostics::journal::event(format_args!(
                "frame retry {} {} {:08x}",
                sequence,
                data.len(),
                gabix_kernel::boot_record::crc32(data)
            ));
        }
        Some(sent)
    }
}

pub fn flush(device: &mut impl FrameDevice, local_ip: [u8; 4]) {
    sockets(|sockets_state| {
        if let Some(peer) = sockets_state.peer.as_mut() {
            #[cfg(feature = "pi-frame-loss-test")]
            let _port = peer.tcp.endpoints().local_port;
            if peer.tcp.endpoints().local_ip != local_ip
                || !peer.tcp.transmit(
                    device.mac_address(),
                    crate::drivers::timer::uptime_millis(),
                    |frame, _seq, _data, _attempt| {
                        #[cfg(feature = "pi-frame-loss-test")]
                        {
                            peer.loss
                                .submit(device, _port, frame, _seq, _data, _attempt)
                        }
                        #[cfg(not(feature = "pi-frame-loss-test"))]
                        {
                            Some(device.transmit(frame))
                        }
                    },
                )
            {
                sockets_state.peer = None;
            }
        }
    });
}

pub(crate) enum PollReason {
    Waiting,
    WriteAccepted,
}

// No socket borrow or user-buffer reference crosses this call. SVC normally
// masks IRQs; allow the existing timer handler to run while waiting for Wi-Fi.
fn wait_for(
    service: &mut impl FnMut(PollReason),
    mut ready: impl FnMut(&mut Sockets) -> Option<u32>,
) -> u32 {
    unsafe {
        core::arch::asm!("cpsie i", "isb");
    }
    loop {
        if let Some(value) = sockets(&mut ready) {
            return value;
        }
        service(PollReason::Waiting);
        // Sleeps at most one 100 Hz timer period when the network is idle.
        unsafe {
            core::arch::asm!("wfi");
        }
    }
}

pub(crate) fn syscall(
    number: u32,
    fd: u32,
    arg: u32,
    len: u32,
    mut service: impl FnMut(PollReason),
) -> Option<u32> {
    let result = match number {
        SYS_SOCKET => sockets(|sockets_state| {
            if !sockets_state.allocated
                && fd == AF_INET
                && arg == SOCK_STREAM
                && (len == 0 || len == u32::from(PROTOCOL_TCP))
            {
                sockets_state.allocated = true;
                LISTENER
            } else {
                ERROR
            }
        }),
        SYS_BIND if fd == LISTENER => {
            if len < 16 || !gabix_armv7::memory::bootstrap_user_range(arg, 16) {
                return Some(ERROR);
            }
            let addr = unsafe { core::slice::from_raw_parts(arg as *const u8, 16) };
            let port = u16::from_be_bytes([addr[2], addr[3]]);
            sockets(|sockets_state| {
                if sockets_state.allocated
                    && sockets_state.port == 0
                    && u16::from_ne_bytes([addr[0], addr[1]]) == 2
                    && addr[4..8] == [0; 4]
                    && port != 0
                {
                    sockets_state.port = port;
                    0
                } else {
                    ERROR
                }
            })
        }
        SYS_LISTEN if fd == LISTENER => sockets(|sockets_state| {
            if sockets_state.port != 0 && sockets_state.allocated && arg > 0 {
                sockets_state.listening = true;
                0
            } else {
                ERROR
            }
        }),
        SYS_ACCEPT if fd == LISTENER && arg == 0 && len == 0 => {
            wait_for(&mut service, |sockets_state| {
                if !sockets_state.listening {
                    return Some(ERROR);
                }
                let peer = sockets_state.peer.as_mut()?;
                if peer.tcp.established() && !peer.accepted {
                    peer.accepted = true;
                    Some(STREAM)
                } else {
                    None
                }
            })
        }
        SYS_READ | SYS_WRITE if fd == STREAM => {
            let size = (len as usize).min(if number == SYS_READ {
                RX_CAPACITY
            } else {
                MAX_SEND
            });
            if size != 0 && !gabix_armv7::memory::bootstrap_user_range(arg, size as u32) {
                return Some(ERROR);
            }
            wait_for(&mut service, |sockets_state| {
                let Some(peer) = sockets_state.peer.as_mut().filter(|peer| peer.accepted) else {
                    return Some(ERROR);
                };
                if size == 0 {
                    return Some(0);
                }
                if number == SYS_READ {
                    let destination =
                        unsafe { core::slice::from_raw_parts_mut(arg as *mut u8, size) };
                    peer.tcp.read(destination).map(|count| count as u32)
                } else {
                    let count = size.min(peer.tcp.writable());
                    if count == 0 {
                        return None;
                    }
                    let data = unsafe { core::slice::from_raw_parts(arg as *const u8, count) };
                    peer.tcp.queue(FLAG_PSH, data);
                    Some(count as u32)
                }
            })
        }
        SYS_CLOSE if fd == STREAM => {
            let ready = wait_for(&mut service, |sockets_state| {
                match sockets_state.peer.as_mut() {
                    Some(peer) if peer.accepted && peer.tcp.idle() => {
                        peer.tcp.queue(FLAG_FIN, &[]);
                        Some(0)
                    }
                    Some(peer) if peer.accepted => None,
                    _ => Some(ERROR),
                }
            });
            if ready == ERROR {
                ERROR
            } else {
                let closed = wait_for(&mut service, |sockets_state| match &sockets_state.peer {
                    None => Some(ERROR),
                    Some(peer) => peer.tcp.idle().then_some(0),
                });
                sockets(|sockets_state| sockets_state.peer = None);
                closed
            }
        }
        SYS_CLOSE if fd == LISTENER => sockets(|sockets_state| {
            if sockets_state.allocated {
                sockets_state.allocated = false;
                sockets_state.listening = false;
                sockets_state.port = 0;
                0
            } else {
                ERROR
            }
        }),
        _ => return None,
    };
    // write() has accepted these bytes. Submit them even if the next user
    // instruction performs computation instead of immediately calling read().
    if number == SYS_WRITE && fd == STREAM && result != ERROR && result != 0 {
        service(PollReason::WriteAccepted);
    }
    Some(result)
}
