//! TCP active-open connection and passive sockets.
//! Active-open sends have a retransmission queue; passive sends are submitted once.

use crate::arch::interrupts::IrqMutex;
use crate::println;
use crate::process::Pid;
use alloc::collections::{BTreeMap, VecDeque};
use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;

pub use gabix_kernel::net::tcp::*;

const CLOCK_GRANULARITY_TICKS: usize = 1;
// Current x86 timer rate is 100 Hz: initial/minimum RTO is 1 s, cap is 60 s.
const INITIAL_RTO_TICKS: usize = 100;
const MAX_RTO_TICKS: usize = 6000;
const SEND_MSS: usize = 1460;
// Predictable teaching-kernel sequence generator; no secret or random input.
const SERVER_ISN_TICK_MULTIPLIER: u32 = 1_103_515_245;
const SERVER_ISN_OFFSET: u32 = 0x33ec_0001;
// Fixed send cap, not an adaptive congestion-control implementation.
const CONGESTION_WINDOW_SEGMENTS: usize = 4;
// Integer weights from RFC 6298 section 2: alpha=1/8, beta=1/4, K=4.
const SRTT_OLD_WEIGHT: usize = 7;
const SRTT_TOTAL_WEIGHT: usize = 8;
const RTTVAR_OLD_WEIGHT: usize = 3;
const RTTVAR_TOTAL_WEIGHT: usize = 4;
const RTO_VARIATION_MULTIPLIER: usize = 4;
const RTO_BACKOFF_MULTIPLIER: usize = 2;
const INITIAL_VARIATION_DIVISOR: usize = 2;
const INITIAL_PEER_WINDOW: u16 = 4096;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TcpState {
    Closed,
    Listen,
    SynSent,
    SynReceived,
    Established,
    FinWait1,
    FinWait2,
    CloseWait,
    Closing,
    LastAck,
    TimeWait,
}

struct TcpControlBlock {
    endpoints: Endpoints,
    state: TcpState,
    send_next: u32,
    send_unacked: u32,
    recv_next: u32,
    send_window: u16,
    receive: Vec<u8>,
    connect_waiter: Option<Pid>,
    recv_waiter: Option<Pid>,
    retransmit_queue: Vec<RetransmitEntry>,
    rtt: RttEstimator,
}

static TCB: IrqMutex<Option<TcpControlBlock>> = IrqMutex::new(None);

pub(crate) struct Outbound {
    pub(crate) dst_ip: [u8; 4],
    pub(crate) bytes: Vec<u8>,
    sequence: u32,
    flags: u8,
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
struct ConnectionKey {
    local_ip: [u8; 4],
    remote_ip: [u8; 4],
    local_port: u16,
    remote_port: u16,
}

// Created on SYN and owned by CONNECTIONS before accept() returns a descriptor.
// Receive bytes accumulate without a queue limit. No retransmission queue or
// peer-window accounting is implemented for these passive connections.
struct ServerConnection {
    endpoints: Endpoints,
    state: TcpState,
    send_next: u32,
    send_unacked: u32,
    recv_next: u32,
    receive: VecDeque<u8>,
    eof: bool,
    recv_waiter: Option<Pid>,
    close_waiter: Option<Pid>,
    listener: Weak<TcpSocket>,
}

enum SocketState {
    Unbound {
        port: Option<u16>,
    },
    Listener {
        port: u16,
        backlog: usize,
        accepted: VecDeque<Arc<TcpSocket>>,
        accept_waiter: Option<Pid>,
    },
    Connection(ServerConnection),
    Closed,
}

pub(crate) struct TcpSocket {
    inner: IrqMutex<SocketState>,
}

lazy_static::lazy_static! {
    // Descriptors keep listeners alive. Stale weak entries remain until reused.
    static ref LISTENERS: IrqMutex<BTreeMap<u16, Weak<TcpSocket>>> =
        IrqMutex::new(BTreeMap::new());
    // Strong references retain connections, including closed ones: removal and
    // TIME_WAIT expiration have not been implemented yet.
    static ref CONNECTIONS: IrqMutex<BTreeMap<ConnectionKey, Arc<TcpSocket>>> =
        IrqMutex::new(BTreeMap::new());
}

impl TcpSocket {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            inner: IrqMutex::new(SocketState::Unbound { port: None }),
        })
    }

    pub(crate) fn bind(&self, port: u16) -> Result<(), ()> {
        if port == 0
            || LISTENERS
                .lock()
                .get(&port)
                .and_then(Weak::upgrade)
                .is_some()
        {
            return Err(());
        }
        let mut state = self.inner.lock();
        match &mut *state {
            SocketState::Unbound { port: bound } if bound.is_none() => {
                *bound = Some(port);
                Ok(())
            }
            _ => Err(()),
        }
    }

    /// Register this port and queue completed handshakes for accept().
    /// Backlog limits the completed queue; half-open connections are unbounded.
    pub(crate) fn listen(self: &Arc<Self>, backlog: usize) -> Result<(), ()> {
        let port = match *self.inner.lock() {
            SocketState::Unbound { port: Some(port) } => port,
            _ => return Err(()),
        };
        let mut listeners = LISTENERS.lock();
        if listeners.get(&port).and_then(Weak::upgrade).is_some() {
            return Err(());
        }
        *self.inner.lock() = SocketState::Listener {
            port,
            backlog: backlog.max(1),
            accepted: VecDeque::new(),
            accept_waiter: None,
        };
        listeners.insert(port, Arc::downgrade(self));
        println!(
            "[tcp] state CLOSED -> LISTEN port={} backlog={}",
            port,
            backlog.max(1)
        );
        Ok(())
    }

    pub(crate) fn pop_accepted(&self) -> Option<Arc<TcpSocket>> {
        match &mut *self.inner.lock() {
            SocketState::Listener { accepted, .. } => accepted.pop_front(),
            _ => None,
        }
    }

    /// Remember one task while the accept queue is empty. A later registration
    /// replaces it; the caller handles blocking after this lock is released.
    pub(crate) fn register_accept_waiter(&self, pid: Pid) -> bool {
        let mut state = self.inner.lock();
        match &mut *state {
            SocketState::Listener {
                accepted,
                accept_waiter,
                ..
            } if accepted.is_empty() => {
                *accept_waiter = Some(pid);
                true
            }
            _ => false,
        }
    }

    /// Consume queued bytes first. An empty queue returns Some(0) after FIN,
    /// or None while waiting for data (also None for a non-connection socket).
    pub fn read(&self, out: &mut [u8]) -> Option<usize> {
        let mut state = self.inner.lock();
        let SocketState::Connection(connection) = &mut *state else {
            return None;
        };
        if connection.receive.is_empty() {
            return if connection.eof { Some(0) } else { None };
        }
        let count = out.len().min(connection.receive.len());
        for byte in &mut out[..count] {
            *byte = connection.receive.pop_front().unwrap();
        }
        Some(count)
    }

    pub(crate) fn register_recv_waiter(&self, pid: Pid) -> bool {
        let mut state = self.inner.lock();
        match &mut *state {
            SocketState::Connection(connection)
                if connection.receive.is_empty() && !connection.eof =>
            {
                connection.recv_waiter = Some(pid);
                true
            }
            _ => false,
        }
    }

    /// Prepare segments and advance send_next; the caller transmits them.
    /// This path has no retry queue and does not consult the peer's window.
    pub fn send(&self, payload: &[u8]) -> Option<Vec<Outbound>> {
        let mut state = self.inner.lock();
        let SocketState::Connection(connection) = &mut *state else {
            return None;
        };
        if connection.state != TcpState::Established && connection.state != TcpState::CloseWait {
            return None;
        }
        let mut result = Vec::new();
        for chunk in payload.chunks(SEND_MSS) {
            let sequence = connection.send_next;
            result.push(build_server(
                connection,
                sequence,
                FLAG_PSH | FLAG_ACK,
                chunk,
            )?);
            connection.send_next = connection.send_next.wrapping_add(chunk.len() as u32);
        }
        Some(result)
    }

    pub(crate) fn close_segment(&self) -> Option<Outbound> {
        let mut state = self.inner.lock();
        let SocketState::Connection(connection) = &mut *state else {
            return None;
        };
        let next = match connection.state {
            TcpState::Established => TcpState::FinWait1,
            TcpState::CloseWait => TcpState::LastAck,
            _ => return None,
        };
        let outbound = build_server(connection, connection.send_next, FLAG_FIN | FLAG_ACK, &[])?;
        connection.send_next = connection.send_next.wrapping_add(1);
        println!(
            "[tcp] state {:?} -> {:?}; FIN seq={}",
            connection.state, next, outbound.sequence
        );
        connection.state = next;
        Some(outbound)
    }

    pub(crate) fn is_closed(&self) -> bool {
        matches!(
            &*self.inner.lock(),
            SocketState::Connection(ServerConnection {
                state: TcpState::Closed,
                ..
            })
        )
    }

    pub(crate) fn register_close_waiter(&self, pid: Pid) -> bool {
        let mut state = self.inner.lock();
        match &mut *state {
            SocketState::Connection(connection) if connection.state != TcpState::Closed => {
                connection.close_waiter = Some(pid);
                true
            }
            _ => false,
        }
    }
}

/// Parse a segment, try the global active connection, then passive sockets.
/// Any returned segment still needs transmission by the caller.
pub fn receive(src_ip: [u8; 4], dst_ip: [u8; 4], bytes: &[u8]) -> Option<Outbound> {
    let segment = TcpSegment::parse(bytes, src_ip, dst_ip)?;
    {
        let mut slot = TCB.lock();
        if let Some(tcb) = slot.as_mut() {
            let matches = src_ip == tcb.endpoints.remote_ip
                && dst_ip == tcb.endpoints.local_ip
                && segment.header.src_port == tcb.endpoints.remote_port
                && segment.header.dst_port == tcb.endpoints.local_port;
            if matches {
                if tcb.state == TcpState::SynSent
                    && segment.header.flags & (FLAG_SYN | FLAG_ACK) == (FLAG_SYN | FLAG_ACK)
                    && segment.header.acknowledgment == tcb.send_next.wrapping_add(1)
                {
                    tcb.send_next = tcb.send_next.wrapping_add(1);
                    acknowledge(tcb, segment.header.acknowledgment, now_ticks());
                    tcb.recv_next = segment.header.sequence.wrapping_add(1);
                    tcb.send_window = segment.header.window;
                    println!(
                        "[tcp] SYN-ACK seq={} ack={} matched",
                        segment.header.sequence, segment.header.acknowledgment
                    );
                    let outbound = build(tcb, FLAG_ACK, &[])?;
                    tcb.state = TcpState::Established;
                    println!(
                        "[tcp] final ACK seq={} ack={}; state SYN_SENT -> ESTABLISHED",
                        tcb.send_next, tcb.recv_next
                    );
                    if let Some(pid) = tcb.connect_waiter.take() {
                        crate::task::wake(pid);
                    }
                    return Some(outbound);
                }
                if tcb.state != TcpState::Established {
                    return None;
                }
                if segment.header.flags & FLAG_ACK != 0 {
                    acknowledge(tcb, segment.header.acknowledgment, now_ticks());
                    tcb.send_window = segment.header.window;
                }
                // Only the exact next sequence is buffered. Duplicate/out-of-order
                // data gets no ACK here; active FIN/RST handling is still absent.
                if !segment.payload.is_empty() && segment.header.sequence == tcb.recv_next {
                    tcb.receive.extend_from_slice(segment.payload);
                    tcb.recv_next = tcb.recv_next.wrapping_add(segment.payload.len() as u32);
                    println!(
                        "[tcp] data rx len={} next_ack={}",
                        segment.payload.len(),
                        tcb.recv_next
                    );
                    let outbound = build(tcb, FLAG_ACK, &[])?;
                    if let Some(pid) = tcb.recv_waiter.take() {
                        crate::task::wake(pid);
                    }
                    return Some(outbound);
                }
                return None;
            }
        }
    }
    receive_server(src_ip, dst_ip, &segment)
}

#[derive(Clone)]
struct RetransmitEntry {
    sequence: u32,
    flags: u8,
    payload: Vec<u8>,
    sent_at: usize,
    retransmitted: bool,
}

fn receive_server(src_ip: [u8; 4], dst_ip: [u8; 4], segment: &TcpSegment<'_>) -> Option<Outbound> {
    let key = ConnectionKey {
        local_ip: dst_ip,
        remote_ip: src_ip,
        local_port: segment.header.dst_port,
        remote_port: segment.header.src_port,
    };
    if let Some(socket) = CONNECTIONS.lock().get(&key).cloned() {
        let mut state = socket.inner.lock();
        let SocketState::Connection(connection) = &mut *state else {
            return None;
        };

        if connection.state == TcpState::SynReceived
            && segment.header.flags & FLAG_ACK != 0
            && segment.header.acknowledgment == connection.send_next
        {
            connection.send_unacked = segment.header.acknowledgment;
            // This branch consumes the handshake ACK without processing any
            // accompanying payload. Queue admission happens after state changes.
            connection.state = TcpState::Established;
            let listener = connection.listener.upgrade()?;
            drop(state);
            let waiter = {
                let mut listener_state = listener.inner.lock();
                let SocketState::Listener {
                    backlog,
                    accepted,
                    accept_waiter,
                    ..
                } = &mut *listener_state
                else {
                    return None;
                };
                // A full queue leaves this established connection in CONNECTIONS
                // without exposing it to accept(); there is no retry admission.
                if accepted.len() >= *backlog {
                    return None;
                }
                accepted.push_back(socket.clone());
                accept_waiter.take()
            };
            println!("[tcp] final ACK received; state SYN_RCVD -> ESTABLISHED");
            if let Some(pid) = waiter {
                crate::task::wake(pid);
            }
            return None;
        }

        // Current teardown advances on any ACK flag; it does not validate that
        // the acknowledgment covers our FIN. Keep this limitation explicit.
        if segment.header.flags & FLAG_ACK != 0 {
            connection.send_unacked = segment.header.acknowledgment;
            let old = connection.state;
            connection.state = match connection.state {
                TcpState::FinWait1 => TcpState::FinWait2,
                TcpState::Closing => TcpState::TimeWait,
                TcpState::LastAck => TcpState::Closed,
                other => other,
            };
            if connection.state != old {
                println!(
                    "[tcp] ACK received; state {:?} -> {:?}",
                    old, connection.state
                );
            }
            if connection.state == TcpState::Closed {
                if let Some(pid) = connection.close_waiter.take() {
                    crate::task::wake(pid);
                }
            }
        }

        // Buffer only contiguous data; duplicates and gaps return without ACK.
        // RST handling and receive-window enforcement are still unimplemented.
        if segment.header.sequence != connection.recv_next {
            return None;
        }
        if !segment.payload.is_empty() {
            connection.receive.extend(segment.payload.iter().copied());
            connection.recv_next = connection
                .recv_next
                .wrapping_add(segment.payload.len() as u32);
            println!(
                "[tcp] server data rx len={} next_ack={}",
                segment.payload.len(),
                connection.recv_next
            );
        }
        if segment.header.flags & FLAG_FIN != 0 {
            connection.recv_next = connection.recv_next.wrapping_add(1);
            connection.eof = true;
            let old = connection.state;
            connection.state = match old {
                TcpState::Established => TcpState::CloseWait,
                TcpState::FinWait1 => TcpState::Closing,
                TcpState::FinWait2 => TcpState::TimeWait,
                other => other,
            };
            println!(
                "[tcp] FIN received; state {:?} -> {:?}; ACK={}",
                old, connection.state, connection.recv_next
            );
        }
        if let Some(pid) = connection.recv_waiter.take() {
            crate::task::wake(pid);
        }
        if !segment.payload.is_empty() || segment.header.flags & FLAG_FIN != 0 {
            return build_server(connection, connection.send_next, FLAG_ACK, &[]);
        }
        return None;
    }

    if segment.header.flags & FLAG_SYN == 0 {
        return None;
    }
    let listener = LISTENERS
        .lock()
        .get(&segment.header.dst_port)
        .and_then(Weak::upgrade)?;
    let has_room = match &*listener.inner.lock() {
        SocketState::Listener {
            backlog, accepted, ..
        } => accepted.len() < *backlog,
        _ => false,
    };
    if !has_room {
        return None;
    }

    let isn = (now_ticks() as u32)
        .wrapping_mul(SERVER_ISN_TICK_MULTIPLIER)
        .wrapping_add(SERVER_ISN_OFFSET);
    let connection = ServerConnection {
        endpoints: Endpoints {
            local_ip: dst_ip,
            remote_ip: src_ip,
            local_port: segment.header.dst_port,
            remote_port: segment.header.src_port,
        },
        state: TcpState::SynReceived,
        send_next: isn.wrapping_add(1),
        send_unacked: isn,
        recv_next: segment.header.sequence.wrapping_add(1),
        receive: VecDeque::new(),
        eof: false,
        recv_waiter: None,
        close_waiter: None,
        listener: Arc::downgrade(&listener),
    };
    let reply = build_server(&connection, isn, FLAG_SYN | FLAG_ACK, &[])?;
    let socket = Arc::new(TcpSocket {
        inner: IrqMutex::new(SocketState::Connection(connection)),
    });
    CONNECTIONS.lock().insert(key, socket);
    println!(
        "[tcp] SYN received on port {}; state LISTEN -> SYN_RCVD; SYN-ACK seq={}",
        segment.header.dst_port, isn
    );
    Some(reply)
}

/// Integer-tick round-trip estimator for the global active-open connection.
/// SRTT smooths measured delay; RTTVAR smooths its absolute deviation. The
/// current timeout includes backoff; a fresh sample resets it to the estimate.
struct RttEstimator {
    srtt_ticks: Option<usize>,
    rttvar_ticks: usize,
    computed_rto_ticks: usize,
    current_rto_ticks: usize,
}

fn build_server(
    connection: &ServerConnection,
    sequence: u32,
    flags: u8,
    payload: &[u8],
) -> Option<Outbound> {
    let mut bytes = Vec::new();
    bytes.resize(SYN_HEADER_BYTES + payload.len(), 0);
    let len = write_segment(
        &mut bytes,
        connection.endpoints,
        sequence,
        if flags & FLAG_ACK != 0 {
            connection.recv_next
        } else {
            0
        },
        flags,
        payload,
    )?;
    bytes.truncate(len);
    Some(Outbound {
        dst_ip: connection.endpoints.remote_ip,
        bytes,
        sequence,
        flags,
    })
}

// Accept advancing cumulative ACKs up to send_next. Remove only fully
// acknowledged entries; partial entries retain their full payload. If this
// ACK removes any retransmitted entry, skip its timing sample (Karn's rule).
fn acknowledge(tcb: &mut TcpControlBlock, acknowledgment: u32, now: usize) {
    if !sequence_after(acknowledgment, tcb.send_unacked)
        || sequence_after(acknowledgment, tcb.send_next)
    {
        return;
    }
    let mut sample = None;
    let mut acknowledged_retransmission = false;
    tcb.retransmit_queue.retain(|entry| {
        if !sequence_after(entry.sequence_end(), acknowledgment) {
            if entry.retransmitted {
                acknowledged_retransmission = true;
            } else {
                sample = Some(now.saturating_sub(entry.sent_at));
            }
            false
        } else {
            true
        }
    });
    tcb.send_unacked = acknowledgment;
    println!(
        "[tcp] ACK={} send_unacked={} retransmit_queue={}",
        acknowledgment,
        tcb.send_unacked,
        tcb.retransmit_queue.len()
    );
    if !acknowledged_retransmission {
        if let Some(sample_ticks) = sample {
            tcb.rtt.record_sample(sample_ticks);
        }
    } else {
        println!("[tcp] Karn: skipped ambiguous RTT sample after retransmission");
    }
}

impl RetransmitEntry {
    /// Exclusive sequence end used for cumulative ACK removal. SYN or FIN
    /// contributes one position here; the generated retained entries never
    /// combine them. Payload length counts sequence positions byte by byte.
    fn sequence_end(&self) -> u32 {
        self.sequence
            .wrapping_add(self.payload.len() as u32)
            .wrapping_add(((self.flags & (FLAG_SYN | FLAG_FIN)) != 0) as u32)
    }
}

pub(crate) fn active_open(endpoints: Endpoints, isn: u32) -> Option<Outbound> {
    let mut tcb = TcpControlBlock {
        endpoints,
        state: TcpState::SynSent,
        send_next: isn,
        send_unacked: isn,
        recv_next: 0,
        send_window: INITIAL_PEER_WINDOW,
        receive: Vec::new(),
        connect_waiter: None,
        recv_waiter: None,
        retransmit_queue: Vec::new(),
        rtt: RttEstimator::new(),
    };
    let outbound = build(&tcb, FLAG_SYN, &[])?;
    retain_for_ack(&mut tcb, isn, FLAG_SYN, &[]);
    println!("[tcp] state CLOSED -> SYN_SENT; SYN seq={}", isn);
    *TCB.lock() = Some(tcb);
    Some(outbound)
}

/// Return the oldest expired segment for transmission.
///
/// The network task polls this after receive processing. Only the global
/// active-open queue is examined; passive ServerConnection has no such queue.
/// Before returning a segment, update its timestamp, mark it retransmitted
/// and double the timeout up to the cap. The caller performs transmission;
/// failure there does not undo these changes. There is no retry-count limit.
pub(crate) fn poll_retransmit(now: usize) -> Option<Outbound> {
    let mut slot = TCB.lock();
    let tcb = slot.as_mut()?;
    let entry = tcb.retransmit_queue.first()?;
    if now.saturating_sub(entry.sent_at) < tcb.rtt.current_rto_ticks {
        return None;
    }
    let sequence = entry.sequence;
    let flags = entry.flags;
    let payload = entry.payload.clone();
    let previous_rto = tcb.rtt.current_rto_ticks;
    tcb.retransmit_queue[0].sent_at = now;
    tcb.retransmit_queue[0].retransmitted = true;
    tcb.rtt.back_off();
    println!(
        "[tcp] RTO expired seq={} len={}; retransmit; rto {} -> {} ticks",
        sequence,
        payload.len(),
        previous_rto,
        tcb.rtt.current_rto_ticks
    );
    build_at(tcb, sequence, flags, &payload)
}

impl RttEstimator {
    const fn new() -> Self {
        Self {
            srtt_ticks: None,
            rttvar_ticks: 0,
            computed_rto_ticks: INITIAL_RTO_TICKS,
            current_rto_ticks: INITIAL_RTO_TICKS,
        }
    }

    fn record_sample(&mut self, sample_ticks: usize) {
        let sample = sample_ticks.max(CLOCK_GRANULARITY_TICKS);
        match self.srtt_ticks {
            None => {
                self.srtt_ticks = Some(sample);
                self.rttvar_ticks =
                    (sample / INITIAL_VARIATION_DIVISOR).max(CLOCK_GRANULARITY_TICKS);
            }
            Some(old_srtt) => {
                // Update variation using the previous smoothed RTT, then
                // update SRTT. Integer division truncates fractional ticks.
                let deviation = old_srtt.abs_diff(sample);
                self.rttvar_ticks =
                    (RTTVAR_OLD_WEIGHT * self.rttvar_ticks + deviation) / RTTVAR_TOTAL_WEIGHT;
                self.srtt_ticks = Some((SRTT_OLD_WEIGHT * old_srtt + sample) / SRTT_TOTAL_WEIGHT);
            }
        }
        let variation = (RTO_VARIATION_MULTIPLIER * self.rttvar_ticks).max(CLOCK_GRANULARITY_TICKS);
        self.computed_rto_ticks = self
            .srtt_ticks
            .unwrap_or(sample)
            .saturating_add(variation)
            .clamp(INITIAL_RTO_TICKS, MAX_RTO_TICKS);
        self.current_rto_ticks = self.computed_rto_ticks;
        println!(
            "[tcp] RTT sample={} ticks srtt={} rttvar={} rto={} ticks",
            sample,
            self.srtt_ticks.unwrap_or(sample),
            self.rttvar_ticks,
            self.current_rto_ticks
        );
    }

    fn back_off(&mut self) {
        self.current_rto_ticks = self
            .current_rto_ticks
            .saturating_mul(RTO_BACKOFF_MULTIPLIER)
            .min(MAX_RTO_TICKS);
    }
}

/// Prepare at most the peer window or fixed four-segment cap, subtracting
/// bytes already in flight. Return the accepted prefix length and segments;
/// callers transmit them separately. Zero accepted bytes is a full window,
/// while None means no established connection, empty input or build failure.
pub(crate) fn send_data(payload: &[u8]) -> Option<(usize, Vec<Outbound>)> {
    let mut slot = TCB.lock();
    let tcb = slot.as_mut()?;
    if tcb.state != TcpState::Established || payload.is_empty() {
        return None;
    }
    let in_flight = tcb.send_next.wrapping_sub(tcb.send_unacked) as usize;
    let window = core::cmp::min(
        tcb.send_window as usize,
        CONGESTION_WINDOW_SEGMENTS * SEND_MSS,
    );
    let allowed = window.saturating_sub(in_flight).min(payload.len());
    if allowed == 0 {
        return Some((0, Vec::new()));
    }

    let mut outbound = Vec::new();
    for chunk in payload[..allowed].chunks(SEND_MSS) {
        let sequence = tcb.send_next;
        let segment = build_at(tcb, sequence, FLAG_PSH | FLAG_ACK, chunk)?;
        retain_for_ack(tcb, sequence, FLAG_PSH | FLAG_ACK, chunk);
        tcb.send_next = tcb.send_next.wrapping_add(chunk.len() as u32);
        println!(
            "[tcp] data tx len={} seq={} next={} in_flight={}",
            chunk.len(),
            sequence,
            tcb.send_next,
            tcb.send_next.wrapping_sub(tcb.send_unacked)
        );
        outbound.push(segment);
    }
    Some((allowed, outbound))
}

// Retain a copy and timestamp when preparing outbound work. Actual device
// transmission happens later, so these times include caller/driver delay.
fn retain_for_ack(tcb: &mut TcpControlBlock, sequence: u32, flags: u8, payload: &[u8]) {
    tcb.retransmit_queue.push(RetransmitEntry {
        sequence,
        flags,
        payload: payload.to_vec(),
        sent_at: now_ticks(),
        retransmitted: false,
    });
}

fn now_ticks() -> usize {
    crate::arch::timer_ticks()
}

fn build(tcb: &TcpControlBlock, flags: u8, payload: &[u8]) -> Option<Outbound> {
    build_at(tcb, tcb.send_next, flags, payload)
}

fn build_at(tcb: &TcpControlBlock, sequence: u32, flags: u8, payload: &[u8]) -> Option<Outbound> {
    let mut bytes = Vec::new();
    bytes.resize(SYN_HEADER_BYTES + payload.len(), 0);
    let len = write_segment(
        &mut bytes,
        tcb.endpoints,
        sequence,
        if flags & FLAG_ACK != 0 {
            tcb.recv_next
        } else {
            0
        },
        flags,
        payload,
    )?;
    bytes.truncate(len);
    Some(Outbound {
        dst_ip: tcb.endpoints.remote_ip,
        bytes,
        sequence,
        flags,
    })
}

pub(crate) fn register_connect_waiter(pid: Pid) -> bool {
    let mut slot = TCB.lock();
    let Some(tcb) = slot.as_mut() else {
        return false;
    };
    if tcb.state == TcpState::Established {
        return false;
    }
    tcb.connect_waiter = Some(pid);
    true
}

pub(crate) fn pop_byte() -> Option<u8> {
    let mut slot = TCB.lock();
    let tcb = slot.as_mut()?;
    if tcb.receive.is_empty() {
        None
    } else {
        Some(tcb.receive.remove(0))
    }
}

pub(crate) fn register_recv_waiter(pid: Pid) -> bool {
    let mut slot = TCB.lock();
    let Some(tcb) = slot.as_mut() else {
        return false;
    };
    if !tcb.receive.is_empty() {
        return false;
    }
    tcb.recv_waiter = Some(pid);
    true
}

/// Compare wrapping TCP sequence numbers within the RFC 9293 half-space.
fn sequence_after(left: u32, right: u32) -> bool {
    (left.wrapping_sub(right) as i32) > 0
}

pub fn state() -> TcpState {
    TCB.lock()
        .as_ref()
        .map(|t| t.state)
        .unwrap_or(TcpState::Closed)
}
