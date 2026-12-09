//! Passive IPv4 stream syscall adapter for the foreground ELF, backed by
//! `gabix_kernel::net::tcp_socket`. All access runs on core 0 in supervisor
//! mode; timer-driven polling only interrupts init in user mode.

use alloc::collections::{BTreeMap, VecDeque};
use alloc::sync::Arc;
use gabix_armv7::interrupts::IrqGuard;
use gabix_kernel::device::FrameDevice;
use gabix_kernel::net::ethernet::{EthernetHeader, ETHERNET_HEADER_LEN, ETHERTYPE_IPV4};
use gabix_kernel::net::ipv4::{Ipv4Header, IPV4_HEADER_LEN};
use gabix_kernel::net::stack::MAX_FRAME_LEN;
use gabix_kernel::net::tcp::PROTOCOL_TCP;
use gabix_kernel::net::tcp_socket::{Outbound, TcpListener, TcpStream, TcpTable, MAX_SEND, RX_CAPACITY};
use gabix_kernel::syscall::{
    SYS_ACCEPT, SYS_BIND, SYS_CLOSE, SYS_LISTEN, SYS_READ, SYS_SOCKET, SYS_WRITE,
};

const AF_INET: u32 = 2;
const SOCK_STREAM: u32 = 1;
const LISTENER: u32 = 3;
const STREAM: u32 = 4;
const ERROR: u32 = u32::MAX;
const TCP_OFFSET: usize = ETHERNET_HEADER_LEN + IPV4_HEADER_LEN;

type PiTcpListener = TcpListener<IrqGuard, ()>;
type PiTcpStream = TcpStream<IrqGuard, ()>;

enum ListenerSlot {
    Unbound,
    Bound(u16),
    Listening(Arc<PiTcpListener>),
}

static TCP_TABLE: TcpTable<IrqGuard, ()> = TcpTable::new();

struct Sockets {
    listener: Option<ListenerSlot>,
    stream: Option<Arc<PiTcpStream>>,
    local_ip: [u8; 4],
    peer_macs: BTreeMap<[u8; 4], [u8; 6]>,
    pending_tx: VecDeque<Outbound>,
}

static mut SOCKETS: Sockets = Sockets {
    listener: None,
    stream: None,
    local_ip: [0; 4],
    peer_macs: BTreeMap::new(),
    pending_tx: VecDeque::new(),
};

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
    let Some(tcp_bytes) = packet.get(IPV4_HEADER_LEN..ip.total_len as usize) else {
        return;
    };
    let now_ms = crate::drivers::timer::uptime_millis();
    sockets(|state| {
        state.local_ip = local_ip;
        state.peer_macs.insert(ip.src_ip, eth.src);
    });
    if let Some(reply) = TCP_TABLE.receive(ip.src_ip, ip.dst_ip, tcp_bytes, now_ms, |_| {}) {
        sockets(|state| state.pending_tx.push_back(reply));
    }
}

pub fn flush(device: &mut impl FrameDevice, local_ip: [u8; 4]) {
    let ip_changed = sockets(|state| state.local_ip != [0; 4] && state.local_ip != local_ip);
    if ip_changed {
        reset();
        return;
    }
    let now_ms = crate::drivers::timer::uptime_millis();
    for retry in TCP_TABLE.poll_retransmit(now_ms, |_| {}) {
        sockets(|state| state.pending_tx.push_back(retry));
    }
    loop {
        let next = sockets(|state| {
            let outbound = state.pending_tx.pop_front()?;
            let peer_mac = state.peer_macs.get(&outbound.dst_ip).copied();
            Some((outbound, peer_mac))
        });
        let Some((outbound, peer_mac)) = next else {
            break;
        };
        if let Some(dst_mac) = peer_mac {
            transmit_outbound(device, local_ip, dst_mac, &outbound);
        }
    }
}

pub fn reset() {
    TCP_TABLE.clear();
    sockets(|state| {
        state.listener = None;
        state.stream = None;
        state.local_ip = [0; 4];
        state.peer_macs.clear();
        state.pending_tx.clear();
    });
}

pub(crate) fn syscall(
    number: u32,
    fd: u32,
    arg: u32,
    len: u32,
    mut service: impl FnMut(PollReason),
) -> Option<u32> {
    let result = match number {
        SYS_SOCKET => sockets(|state| {
            if state.listener.is_none()
                && fd == AF_INET
                && arg == SOCK_STREAM
                && (len == 0 || len == u32::from(PROTOCOL_TCP))
            {
                state.listener = Some(ListenerSlot::Unbound);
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
            sockets(|state| {
                let Some(slot @ ListenerSlot::Unbound) = state.listener.as_mut() else {
                    return ERROR;
                };
                if u16::from_ne_bytes([addr[0], addr[1]]) == 2
                    && addr[4..8] == [0; 4]
                    && TCP_TABLE.port_available(port)
                {
                    *slot = ListenerSlot::Bound(port);
                    0
                } else {
                    ERROR
                }
            })
        }
        SYS_LISTEN if fd == LISTENER => sockets(|state| {
            let Some(slot @ ListenerSlot::Bound(_)) = state.listener.as_mut() else {
                return ERROR;
            };
            let ListenerSlot::Bound(port) = *slot else {
                return ERROR;
            };
            if arg == 0 {
                return ERROR;
            }
            let Some(listener) = TCP_TABLE.listen(port, arg as usize) else {
                return ERROR;
            };
            *slot = ListenerSlot::Listening(listener);
            0
        }),
        SYS_ACCEPT if fd == LISTENER && arg == 0 && len == 0 => {
            wait_for(&mut service, |state| {
                let Some(ListenerSlot::Listening(listener)) = state.listener.as_ref() else {
                    return Some(ERROR);
                };
                let accepted = listener.pop_accepted()?;
                state.stream = Some(accepted);
                Some(STREAM)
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
            wait_for(&mut service, |state| {
                let Some(stream) = state.stream.as_ref() else {
                    return Some(ERROR);
                };
                if size == 0 {
                    return Some(0);
                }
                if number == SYS_READ {
                    let destination =
                        unsafe { core::slice::from_raw_parts_mut(arg as *mut u8, size) };
                    stream.read(destination).map(|count| count as u32)
                } else {
                    let data = unsafe { core::slice::from_raw_parts(arg as *const u8, size) };
                    let now_ms = crate::drivers::timer::uptime_millis();
                    let Some((accepted, segments)) = stream.write(data, now_ms) else {
                        return Some(ERROR);
                    };
                    if accepted == 0 {
                        return None;
                    }
                    state.pending_tx.extend(segments);
                    Some(accepted as u32)
                }
            })
        }
        SYS_CLOSE if fd == STREAM => {
            let initiated = sockets(|state| {
                let Some(stream) = state.stream.as_ref() else {
                    return false;
                };
                let now_ms = crate::drivers::timer::uptime_millis();
                if let Some(fin) = stream.close(now_ms) {
                    state.pending_tx.push_back(fin);
                }
                true
            });
            if !initiated {
                ERROR
            } else {
                let closed = wait_for(&mut service, |state| match state.stream.as_ref() {
                    None => Some(ERROR),
                    Some(stream) => stream.is_closed().then_some(0),
                });
                sockets(|state| state.stream = None);
                closed
            }
        }
        SYS_CLOSE if fd == LISTENER => sockets(|state| {
            if state.listener.take().is_some() {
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

pub(crate) enum PollReason {
    Waiting,
    WriteAccepted,
}

fn transmit_outbound(
    device: &mut impl FrameDevice,
    local_ip: [u8; 4],
    dst_mac: [u8; 6],
    outbound: &Outbound,
) {
    let total = TCP_OFFSET + outbound.bytes.len();
    if total > MAX_FRAME_LEN {
        return;
    }
    let mut frame = [0u8; MAX_FRAME_LEN];
    frame[..ETHERNET_HEADER_LEN].copy_from_slice(
        &EthernetHeader {
            dst: dst_mac,
            src: device.mac_address(),
            ethertype: ETHERTYPE_IPV4,
        }
        .to_bytes(),
    );
    frame[ETHERNET_HEADER_LEN..TCP_OFFSET].copy_from_slice(&Ipv4Header::build(
        PROTOCOL_TCP,
        local_ip,
        outbound.dst_ip,
        outbound.bytes.len(),
    ));
    frame[TCP_OFFSET..total].copy_from_slice(&outbound.bytes);
    let _ = device.transmit(&frame[..total]);
}

// Each borrow ends before calling poll_ethernet_and_reply, which can re-enter
// receive/flush. Only the foreground program can own descriptors 3 and 4.
fn sockets<T>(operation: impl FnOnce(&mut Sockets) -> T) -> T {
    unsafe { operation(&mut *core::ptr::addr_of_mut!(SOCKETS)) }
}
