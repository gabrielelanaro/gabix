//! Shared TCP listeners, active/passive connections, RTT estimation, and retransmission.
//!
//! All timestamps are in milliseconds supplied by the caller. Waiter handles are
//! generic over `W` and woken via a callback after all internal locks are dropped.
//! Segments are returned as Layer-4 `Outbound` payloads for the caller's IPv4/NIC
//! layer to encapsulate and transmit.

use crate::net::tcp::{
    write_segment_with_window, Endpoints, TcpHeader, TcpSegment, FLAG_ACK, FLAG_FIN, FLAG_PSH,
    FLAG_RST, FLAG_SYN, SYN_HEADER_BYTES,
};
use crate::sync::{InterruptGuard, IrqMutex};
use alloc::collections::{BTreeMap, VecDeque};
use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;

pub const RX_CAPACITY: usize = 4096;
pub const MAX_SEND: usize = 536; // Default IPv4 TCP MSS without negotiated options.

const CLOCK_GRANULARITY_MS: u64 = 10;
const INITIAL_RTO_MS: u64 = 1_000;
const MAX_RTO_MS: u64 = 60_000;
const MAX_RETRANSMITS: u8 = 10;
const CONGESTION_WINDOW_SEGMENTS: usize = 4;
const INITIAL_PEER_WINDOW: u16 = 4096;
// Predictable teaching-kernel sequence generator; no secret or random input.
const SERVER_ISN_MS_MULTIPLIER: u32 = 1_103_515_245;
const SERVER_ISN_OFFSET: u32 = 0x33ec_0001;
// Integer weights from RFC 6298 section 2: alpha=1/8, beta=1/4, K=4.
const SRTT_OLD_WEIGHT: u64 = 7;
const SRTT_TOTAL_WEIGHT: u64 = 8;
const RTTVAR_OLD_WEIGHT: u64 = 3;
const RTTVAR_TOTAL_WEIGHT: u64 = 4;
const RTO_VARIATION_MULTIPLIER: u64 = 4;
const RTO_BACKOFF_MULTIPLIER: u64 = 2;
const INITIAL_VARIATION_DIVISOR: u64 = 2;

pub struct Outbound {
    pub dst_ip: [u8; 4],
    pub bytes: Vec<u8>,
}

enum TcpState<G, W> {
    Closed,
    SynSent {
        connect_waiter: Option<W>,
    },
    SynReceived {
        listener: Weak<TcpListener<G, W>>,
    },
    Established {
        recv_waiter: Option<W>,
    },
    FinWait1 {
        recv_waiter: Option<W>,
        close_waiter: Option<W>,
    },
    FinWait2 {
        recv_waiter: Option<W>,
    },
    CloseWait,
    Closing {
        close_waiter: Option<W>,
    },
    LastAck {
        close_waiter: Option<W>,
    },
    TimeWait,
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
struct ConnectionKey {
    local_ip: [u8; 4],
    remote_ip: [u8; 4],
    local_port: u16,
    remote_port: u16,
}

#[derive(Clone)]
struct RetransmitEntry {
    sequence: u32,
    flags: u8,
    payload: Vec<u8>,
    sent_at_ms: u64,
    retransmitted: bool,
    attempts: u8,
}

enum RttEstimator {
    Initial {
        rto_ms: u64,
    },
    Measured {
        srtt_ms: u64,
        rttvar_ms: u64,
        rto_ms: u64,
    },
}

struct Connection<G, W> {
    endpoints: Endpoints,
    state: TcpState<G, W>,
    send_next: u32,
    send_unacked: u32,
    recv_next: u32,
    send_window: u16,
    receive: VecDeque<u8>,
    retransmit_queue: Vec<RetransmitEntry>,
    rtt: RttEstimator,
}

struct AcceptQueue<G, W> {
    backlog: usize,
    accepted: VecDeque<Arc<TcpStream<G, W>>>,
    accept_waiter: Option<W>,
}

/// Passive TCP listener bound to a port and registered in a `TcpTable`.
pub struct TcpListener<G, W> {
    accept_queue: IrqMutex<AcceptQueue<G, W>, G>,
}

/// Active or accepted TCP stream registered in a `TcpTable`.
pub struct TcpStream<G, W> {
    connection: IrqMutex<Connection<G, W>, G>,
}

/// Registry of active TCP listeners and connections for one network interface.
pub struct TcpTable<G, W> {
    listeners: IrqMutex<BTreeMap<u16, Weak<TcpListener<G, W>>>, G>,
    connections: IrqMutex<BTreeMap<ConnectionKey, Arc<TcpStream<G, W>>>, G>,
}

impl<G, W> Default for TcpTable<G, W> {
    fn default() -> Self {
        Self::new()
    }
}

impl<G, W> TcpTable<G, W> {
    pub const fn new() -> Self {
        Self {
            listeners: IrqMutex::new(BTreeMap::new()),
            connections: IrqMutex::new(BTreeMap::new()),
        }
    }
}

impl<G: InterruptGuard, W: Copy + Eq> TcpTable<G, W> {
    pub fn port_available(&self, port: u16) -> bool {
        port != 0
            && self
                .listeners
                .lock()
                .get(&port)
                .and_then(Weak::upgrade)
                .is_none()
    }

    /// Register `port` and queue completed handshakes for `TcpListener::pop_accepted`.
    pub fn listen(&self, port: u16, backlog: usize) -> Option<Arc<TcpListener<G, W>>> {
        if port == 0 {
            return None;
        }
        let mut listeners = self.listeners.lock();
        if listeners.get(&port).and_then(Weak::upgrade).is_some() {
            return None;
        }
        let listener = Arc::new(TcpListener {
            accept_queue: IrqMutex::new(AcceptQueue {
                backlog: backlog.max(1),
                accepted: VecDeque::new(),
                accept_waiter: None,
            }),
        });
        listeners.insert(port, Arc::downgrade(&listener));
        Some(listener)
    }

    /// Start an active-open handshake and register the resulting stream in `self`.
    pub fn connect(
        &self,
        endpoints: Endpoints,
        isn: u32,
        now_ms: u64,
    ) -> Option<(Arc<TcpStream<G, W>>, Outbound)> {
        let key = ConnectionKey {
            local_ip: endpoints.local_ip,
            remote_ip: endpoints.remote_ip,
            local_port: endpoints.local_port,
            remote_port: endpoints.remote_port,
        };
        let mut connections = self.connections.lock();
        if connections.contains_key(&key) {
            return None;
        }
        let mut connection = Connection {
            endpoints,
            state: TcpState::SynSent {
                connect_waiter: None,
            },
            send_next: isn.wrapping_add(1),
            send_unacked: isn,
            recv_next: 0,
            send_window: INITIAL_PEER_WINDOW,
            receive: VecDeque::new(),
            retransmit_queue: Vec::new(),
            rtt: RttEstimator::new(),
        };
        let outbound = build_segment(&connection, isn, FLAG_SYN, &[])?;
        retain_for_ack(&mut connection, isn, FLAG_SYN, &[], now_ms);
        let stream = Arc::new(TcpStream {
            connection: IrqMutex::new(connection),
        });
        connections.insert(key, stream.clone());
        Some((stream, outbound))
    }

    /// Drop every registered listener and connection (e.g. when resetting a
    /// single-program foreground service).
    pub fn clear(&self) {
        self.listeners.lock().clear();
        self.connections.lock().clear();
    }

    /// Process one incoming TCP segment. Returns any immediate reply segment
    /// and invokes `wake` for every affected waiter after releasing all locks.
    pub fn receive(
        &self,
        src_ip: [u8; 4],
        dst_ip: [u8; 4],
        bytes: &[u8],
        now_ms: u64,
        mut wake: impl FnMut(W),
    ) -> Option<Outbound> {
        let segment = TcpSegment::parse(bytes, src_ip, dst_ip)?;
        let key = ConnectionKey {
            local_ip: dst_ip,
            remote_ip: src_ip,
            local_port: segment.header.dst_port,
            remote_port: segment.header.src_port,
        };
        let stream = self.connections.lock().get(&key).cloned();
        if let Some(stream) = stream {
            return self.receive_for_connection(key, stream, &segment, now_ms, &mut wake);
        }
        self.receive_syn(key, src_ip, dst_ip, segment.header, now_ms)
    }

    /// Collect the oldest expired unacknowledged segment from each live
    /// connection, updating timestamps and RTO backoff. Connections exceeding
    /// the retry limit are closed and removed.
    pub fn poll_retransmit(&self, now_ms: u64, mut wake: impl FnMut(W)) -> Vec<Outbound> {
        let snapshot: Vec<(ConnectionKey, Arc<TcpStream<G, W>>)> = self
            .connections
            .lock()
            .iter()
            .map(|(k, v)| (*k, v.clone()))
            .collect();
        let mut outbound = Vec::new();
        let mut expired_keys = Vec::new();
        let mut waiters = Vec::new();

        for (key, stream) in snapshot {
            let mut connection = stream.connection.lock();
            let Some(entry) = connection.retransmit_queue.first() else {
                continue;
            };
            if now_ms.saturating_sub(entry.sent_at_ms) < connection.rtt.rto_ms() {
                continue;
            }
            if entry.attempts >= MAX_RETRANSMITS {
                connection.retransmit_queue.clear();
                waiters.extend(connection.state.close_abruptly().into_iter().flatten());
                expired_keys.push(key);
                continue;
            }
            let sequence = entry.sequence;
            let flags = entry.flags;
            let payload = entry.payload.clone();
            connection.retransmit_queue[0].sent_at_ms = now_ms;
            connection.retransmit_queue[0].retransmitted = true;
            connection.retransmit_queue[0].attempts += 1;
            connection.rtt.back_off();
            if let Some(segment) = build_segment(&connection, sequence, flags, &payload) {
                outbound.push(segment);
            }
        }

        if !expired_keys.is_empty() {
            let mut connections = self.connections.lock();
            for key in expired_keys {
                connections.remove(&key);
            }
        }
        for waiter in waiters {
            wake(waiter);
        }
        outbound
    }

    fn receive_for_connection(
        &self,
        key: ConnectionKey,
        stream: Arc<TcpStream<G, W>>,
        segment: &TcpSegment<'_>,
        now_ms: u64,
        wake: &mut impl FnMut(W),
    ) -> Option<Outbound> {
        let mut woken = [None; 2];
        let mut woken_len = 0;
        let mut remove_connection = false;
        let mut promoted_listener = None;
        let reply;

        {
            let mut connection = stream.connection.lock();
            let header = segment.header;

            if header.flags & FLAG_RST != 0 {
                if header.sequence == connection.recv_next {
                    connection.retransmit_queue.clear();
                    for waiter in connection.state.close_abruptly() {
                        push_waiter(&mut woken, &mut woken_len, waiter);
                    }
                    remove_connection = true;
                }
                reply = None;
            } else if matches!(connection.state, TcpState::SynSent { .. }) {
                if header.flags & (FLAG_SYN | FLAG_ACK) == (FLAG_SYN | FLAG_ACK)
                    && header.acknowledgment == connection.send_next
                {
                    acknowledge(&mut connection, header.acknowledgment, now_ms);
                    connection.recv_next = header.sequence.wrapping_add(1);
                    connection.send_window = header.window;
                    if let TcpState::SynSent { connect_waiter } = core::mem::replace(
                        &mut connection.state,
                        TcpState::Established { recv_waiter: None },
                    ) {
                        push_waiter(&mut woken, &mut woken_len, connect_waiter);
                    }
                    reply = build_segment(&connection, connection.send_next, FLAG_ACK, &[]);
                } else {
                    reply = None;
                }
            } else if matches!(connection.state, TcpState::SynReceived { .. }) {
                if header.flags & FLAG_SYN != 0
                    && header.sequence.wrapping_add(1) == connection.recv_next
                {
                    reply = build_segment(
                        &connection,
                        connection.send_unacked,
                        FLAG_SYN | FLAG_ACK,
                        &[],
                    );
                } else if header.flags & FLAG_ACK != 0
                    && header.acknowledgment == connection.send_next
                {
                    acknowledge(&mut connection, header.acknowledgment, now_ms);
                    connection.send_window = header.window;
                    if let TcpState::SynReceived { listener } = core::mem::replace(
                        &mut connection.state,
                        TcpState::Established { recv_waiter: None },
                    ) {
                        promoted_listener = listener.upgrade();
                    }
                    reply = None;
                } else {
                    reply = None;
                }
            } else {
                if header.flags & FLAG_ACK != 0 {
                    acknowledge(&mut connection, header.acknowledgment, now_ms);
                    connection.send_window = header.window;
                    if connection.send_unacked == connection.send_next {
                        let (next_state, close_waiter) = match core::mem::replace(
                            &mut connection.state,
                            TcpState::Closed,
                        ) {
                            TcpState::FinWait1 {
                                recv_waiter,
                                close_waiter,
                            } => (TcpState::FinWait2 { recv_waiter }, close_waiter),
                            TcpState::Closing { close_waiter } => {
                                (TcpState::TimeWait, close_waiter)
                            }
                            TcpState::LastAck { close_waiter } => (TcpState::Closed, close_waiter),
                            other => (other, None),
                        };
                        connection.state = next_state;
                        push_waiter(&mut woken, &mut woken_len, close_waiter);
                        if matches!(connection.state, TcpState::Closed) {
                            remove_connection = true;
                        }
                    }
                }

                if header.sequence != connection.recv_next {
                    reply = if !segment.payload.is_empty() || header.flags & FLAG_FIN != 0 {
                        build_segment(&connection, connection.send_next, FLAG_ACK, &[])
                    } else {
                        None
                    };
                } else {
                    let mut accepted_bytes = 0;
                    if !segment.payload.is_empty() && !connection.state.peer_closed() {
                        let room = RX_CAPACITY.saturating_sub(connection.receive.len());
                        accepted_bytes = segment.payload.len().min(room);
                        connection
                            .receive
                            .extend(segment.payload[..accepted_bytes].iter().copied());
                        connection.recv_next =
                            connection.recv_next.wrapping_add(accepted_bytes as u32);
                    }
                    let fin_accepted = header.flags & FLAG_FIN != 0
                        && accepted_bytes == segment.payload.len()
                        && !connection.state.peer_closed();
                    if fin_accepted {
                        connection.recv_next = connection.recv_next.wrapping_add(1);
                        let (next_state, recv_waiter) = match core::mem::replace(
                            &mut connection.state,
                            TcpState::Closed,
                        ) {
                            TcpState::Established { recv_waiter } => {
                                (TcpState::CloseWait, recv_waiter)
                            }
                            TcpState::FinWait1 {
                                recv_waiter,
                                close_waiter,
                            } => (TcpState::Closing { close_waiter }, recv_waiter),
                            TcpState::FinWait2 { recv_waiter } => {
                                (TcpState::TimeWait, recv_waiter)
                            }
                            other => (other, None),
                        };
                        connection.state = next_state;
                        push_waiter(&mut woken, &mut woken_len, recv_waiter);
                    } else if accepted_bytes > 0 {
                        push_waiter(
                            &mut woken,
                            &mut woken_len,
                            connection.state.take_recv_waiter(),
                        );
                    }
                    reply = if !segment.payload.is_empty() || header.flags & FLAG_FIN != 0 {
                        build_segment(&connection, connection.send_next, FLAG_ACK, &[])
                    } else {
                        None
                    };
                }
            }
        }

        if let Some(listener) = promoted_listener {
            let accept_waiter = {
                let mut queue = listener.accept_queue.lock();
                if queue.accepted.len() < queue.backlog {
                    queue.accepted.push_back(stream);
                    queue.accept_waiter.take()
                } else {
                    None
                }
            };
            push_waiter(&mut woken, &mut woken_len, accept_waiter);
        }

        if remove_connection {
            self.connections.lock().remove(&key);
        }

        for waiter in woken[..woken_len].iter().flatten() {
            wake(*waiter);
        }
        reply
    }

    fn receive_syn(
        &self,
        key: ConnectionKey,
        src_ip: [u8; 4],
        dst_ip: [u8; 4],
        header: TcpHeader,
        now_ms: u64,
    ) -> Option<Outbound> {
        if header.flags & (FLAG_SYN | FLAG_ACK | FLAG_RST | FLAG_FIN) != FLAG_SYN {
            return None;
        }
        let listener = self
            .listeners
            .lock()
            .get(&header.dst_port)
            .and_then(Weak::upgrade)?;
        let has_room = {
            let queue = listener.accept_queue.lock();
            queue.accepted.len() < queue.backlog
        };
        if !has_room {
            return None;
        }

        let isn = (now_ms as u32)
            .wrapping_mul(SERVER_ISN_MS_MULTIPLIER)
            .wrapping_add(SERVER_ISN_OFFSET);
        let mut connection = Connection {
            endpoints: Endpoints {
                local_ip: dst_ip,
                remote_ip: src_ip,
                local_port: header.dst_port,
                remote_port: header.src_port,
            },
            state: TcpState::SynReceived {
                listener: Arc::downgrade(&listener),
            },
            send_next: isn.wrapping_add(1),
            send_unacked: isn,
            recv_next: header.sequence.wrapping_add(1),
            send_window: header.window,
            receive: VecDeque::new(),
            retransmit_queue: Vec::new(),
            rtt: RttEstimator::new(),
        };
        let reply = build_segment(&connection, isn, FLAG_SYN | FLAG_ACK, &[])?;
        retain_for_ack(&mut connection, isn, FLAG_SYN | FLAG_ACK, &[], now_ms);
        let stream = Arc::new(TcpStream {
            connection: IrqMutex::new(connection),
        });
        self.connections.lock().insert(key, stream);
        Some(reply)
    }
}

impl<G: InterruptGuard, W: Copy + Eq> TcpListener<G, W> {
    pub fn pop_accepted(&self) -> Option<Arc<TcpStream<G, W>>> {
        self.accept_queue.lock().accepted.pop_front()
    }

    pub fn register_accept_waiter(&self, waiter: W) -> bool {
        let mut queue = self.accept_queue.lock();
        if queue.accepted.is_empty() {
            queue.accept_waiter = Some(waiter);
            true
        } else {
            false
        }
    }
}

impl<G: InterruptGuard, W: Copy + Eq> TcpStream<G, W> {
    /// Return `None` while the active handshake is still in progress,
    /// `Some(true)` once established, or `Some(false)` if reset or closed.
    pub fn connect_result(&self) -> Option<bool> {
        match self.connection.lock().state {
            TcpState::SynSent { .. } => None,
            TcpState::Established { .. } | TcpState::CloseWait => Some(true),
            _ => Some(false),
        }
    }

    pub fn register_connect_waiter(&self, waiter: W) -> bool {
        let mut connection = self.connection.lock();
        if let TcpState::SynSent { connect_waiter } = &mut connection.state {
            *connect_waiter = Some(waiter);
            true
        } else {
            false
        }
    }

    /// Consume queued bytes first. An empty queue returns `Some(0)` after FIN/RST,
    /// or `None` while waiting for data.
    pub fn read(&self, out: &mut [u8]) -> Option<usize> {
        let mut connection = self.connection.lock();
        if connection.receive.is_empty() {
            return if connection.state.peer_closed() {
                Some(0)
            } else {
                None
            };
        }
        let count = out.len().min(connection.receive.len());
        for byte in &mut out[..count] {
            *byte = connection.receive.pop_front().unwrap();
        }
        Some(count)
    }

    pub fn register_recv_waiter(&self, waiter: W) -> bool {
        let mut connection = self.connection.lock();
        if connection.receive.is_empty() {
            if let TcpState::Established { recv_waiter }
            | TcpState::FinWait1 { recv_waiter, .. }
            | TcpState::FinWait2 { recv_waiter } = &mut connection.state
            {
                *recv_waiter = Some(waiter);
                return true;
            }
        }
        false
    }

    /// Prepare window-bounded segments, record them for retransmission, and
    /// return `(accepted_bytes, segments)`. Returns `Some((0, []))` when the
    /// send window is temporarily full, or `None` if not writable.
    pub fn write(&self, payload: &[u8], now_ms: u64) -> Option<(usize, Vec<Outbound>)> {
        let mut connection = self.connection.lock();
        if !matches!(
            connection.state,
            TcpState::Established { .. } | TcpState::CloseWait
        ) {
            return None;
        }
        if payload.is_empty() {
            return Some((0, Vec::new()));
        }
        let in_flight = connection.send_next.wrapping_sub(connection.send_unacked) as usize;
        let window = core::cmp::min(
            connection.send_window as usize,
            CONGESTION_WINDOW_SEGMENTS * MAX_SEND,
        );
        let allowed = window.saturating_sub(in_flight).min(payload.len());
        if allowed == 0 {
            return Some((0, Vec::new()));
        }

        let mut outbound = Vec::new();
        for chunk in payload[..allowed].chunks(MAX_SEND) {
            let sequence = connection.send_next;
            let segment = build_segment(&connection, sequence, FLAG_PSH | FLAG_ACK, chunk)?;
            retain_for_ack(&mut connection, sequence, FLAG_PSH | FLAG_ACK, chunk, now_ms);
            connection.send_next = connection.send_next.wrapping_add(chunk.len() as u32);
            outbound.push(segment);
        }
        Some((allowed, outbound))
    }

    /// Transition to a closing state, enqueue FIN for retransmission, and
    /// return the FIN segment for immediate transmission.
    pub fn close(&self, now_ms: u64) -> Option<Outbound> {
        let mut connection = self.connection.lock();
        if !matches!(
            connection.state,
            TcpState::Established { .. } | TcpState::CloseWait
        ) {
            return None;
        }
        let sequence = connection.send_next;
        let outbound = build_segment(&connection, sequence, FLAG_FIN | FLAG_ACK, &[])?;
        let next = match core::mem::replace(&mut connection.state, TcpState::Closed) {
            TcpState::Established { recv_waiter } => TcpState::FinWait1 {
                recv_waiter,
                close_waiter: None,
            },
            TcpState::CloseWait => TcpState::LastAck { close_waiter: None },
            other => {
                connection.state = other;
                return None;
            }
        };
        retain_for_ack(&mut connection, sequence, FLAG_FIN | FLAG_ACK, &[], now_ms);
        connection.send_next = sequence.wrapping_add(1);
        connection.state = next;
        Some(outbound)
    }

    /// True once a closing handshake has had its FIN acknowledged (or been reset).
    pub fn is_closed(&self) -> bool {
        matches!(
            self.connection.lock().state,
            TcpState::Closed | TcpState::FinWait2 { .. } | TcpState::TimeWait
        )
    }

    pub fn register_close_waiter(&self, waiter: W) -> bool {
        let mut connection = self.connection.lock();
        match &mut connection.state {
            TcpState::FinWait1 { close_waiter, .. }
            | TcpState::Closing { close_waiter }
            | TcpState::LastAck { close_waiter } => {
                *close_waiter = Some(waiter);
                true
            }
            _ => false,
        }
    }
}

impl<G, W> TcpState<G, W> {
    fn peer_closed(&self) -> bool {
        matches!(
            self,
            Self::CloseWait
                | Self::Closing { .. }
                | Self::LastAck { .. }
                | Self::TimeWait
                | Self::Closed
        )
    }

    fn take_recv_waiter(&mut self) -> Option<W> {
        match self {
            Self::Established { recv_waiter }
            | Self::FinWait1 { recv_waiter, .. }
            | Self::FinWait2 { recv_waiter } => recv_waiter.take(),
            _ => None,
        }
    }

    fn close_abruptly(&mut self) -> [Option<W>; 2] {
        match core::mem::replace(self, Self::Closed) {
            Self::SynSent { connect_waiter } => [connect_waiter, None],
            Self::Established { recv_waiter } | Self::FinWait2 { recv_waiter } => {
                [recv_waiter, None]
            }
            Self::FinWait1 {
                recv_waiter,
                close_waiter,
            } => [recv_waiter, close_waiter],
            Self::Closing { close_waiter } | Self::LastAck { close_waiter } => [close_waiter, None],
            Self::SynReceived { .. } | Self::CloseWait | Self::TimeWait | Self::Closed => {
                [None, None]
            }
        }
    }
}

fn push_waiter<W: Copy>(slots: &mut [Option<W>; 2], len: &mut usize, waiter: Option<W>) {
    if let Some(waiter) = waiter {
        if *len < slots.len() {
            slots[*len] = Some(waiter);
            *len += 1;
        }
    }
}

// Accept advancing cumulative ACKs up to send_next. Remove only fully
// acknowledged entries; skip RTT updates if any retransmitted entry was
// acknowledged (Karn's rule).
fn acknowledge<G, W>(connection: &mut Connection<G, W>, acknowledgment: u32, now_ms: u64) {
    if !sequence_after(acknowledgment, connection.send_unacked)
        || sequence_after(acknowledgment, connection.send_next)
    {
        return;
    }
    let mut sample = None;
    let mut acknowledged_retransmission = false;
    connection.retransmit_queue.retain(|entry| {
        if !sequence_after(entry.sequence_end(), acknowledgment) {
            if entry.retransmitted {
                acknowledged_retransmission = true;
            } else {
                sample = Some(now_ms.saturating_sub(entry.sent_at_ms));
            }
            false
        } else {
            true
        }
    });
    connection.send_unacked = acknowledgment;
    if !acknowledged_retransmission {
        if let Some(sample_ms) = sample {
            connection.rtt.record_sample(sample_ms);
        }
    }
}

fn retain_for_ack<G, W>(
    connection: &mut Connection<G, W>,
    sequence: u32,
    flags: u8,
    payload: &[u8],
    now_ms: u64,
) {
    connection.retransmit_queue.push(RetransmitEntry {
        sequence,
        flags,
        payload: payload.to_vec(),
        sent_at_ms: now_ms,
        retransmitted: false,
        attempts: 1,
    });
}

fn build_segment<G, W>(
    connection: &Connection<G, W>,
    sequence: u32,
    flags: u8,
    payload: &[u8],
) -> Option<Outbound> {
    let mut bytes = alloc::vec![0; SYN_HEADER_BYTES + payload.len()];
    let window = RX_CAPACITY.saturating_sub(connection.receive.len()) as u16;
    let len = write_segment_with_window(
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
        window,
    )?;
    bytes.truncate(len);
    Some(Outbound {
        dst_ip: connection.endpoints.remote_ip,
        bytes,
    })
}

impl RetransmitEntry {
    fn sequence_end(&self) -> u32 {
        self.sequence
            .wrapping_add(self.payload.len() as u32)
            .wrapping_add(((self.flags & (FLAG_SYN | FLAG_FIN)) != 0) as u32)
    }
}

impl RttEstimator {
    const fn new() -> Self {
        Self::Initial {
            rto_ms: INITIAL_RTO_MS,
        }
    }

    const fn rto_ms(&self) -> u64 {
        match *self {
            Self::Initial { rto_ms } | Self::Measured { rto_ms, .. } => rto_ms,
        }
    }

    fn record_sample(&mut self, sample_ms: u64) {
        let sample = sample_ms.max(CLOCK_GRANULARITY_MS);
        let (srtt_ms, rttvar_ms) = match *self {
            Self::Initial { .. } => (
                sample,
                (sample / INITIAL_VARIATION_DIVISOR).max(CLOCK_GRANULARITY_MS),
            ),
            Self::Measured {
                srtt_ms,
                rttvar_ms,
                ..
            } => {
                let deviation = srtt_ms.abs_diff(sample);
                (
                    (SRTT_OLD_WEIGHT * srtt_ms + sample) / SRTT_TOTAL_WEIGHT,
                    (RTTVAR_OLD_WEIGHT * rttvar_ms + deviation) / RTTVAR_TOTAL_WEIGHT,
                )
            }
        };
        let variation = (RTO_VARIATION_MULTIPLIER * rttvar_ms).max(CLOCK_GRANULARITY_MS);
        let rto_ms = srtt_ms
            .saturating_add(variation)
            .clamp(INITIAL_RTO_MS, MAX_RTO_MS);
        *self = Self::Measured {
            srtt_ms,
            rttvar_ms,
            rto_ms,
        };
    }

    fn back_off(&mut self) {
        let rto_ms = match self {
            Self::Initial { rto_ms } | Self::Measured { rto_ms, .. } => rto_ms,
        };
        *rto_ms = rto_ms
            .saturating_mul(RTO_BACKOFF_MULTIPLIER)
            .min(MAX_RTO_MS);
    }
}

/// Compare wrapping TCP sequence numbers within the RFC 9293 half-space.
fn sequence_after(left: u32, right: u32) -> bool {
    (left.wrapping_sub(right) as i32) > 0
}
