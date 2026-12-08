//! UDP socket ownership, datagram queues, port registry, and waiter handoff.
//!
//! A port identifies one socket in a `UdpTable`. File descriptors hold strong
//! `Arc` handles; the port table holds `Weak` handles so it does not keep
//! sockets alive. Datagram payloads are copied into an unbounded FIFO queue.
//! Waiters are parameterized by `W` and woken via a callback after all locks
//! have been released.

use crate::sync::{InterruptGuard, IrqMutex};
use alloc::collections::{BTreeMap, VecDeque};
use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Endpoint {
    pub ip: [u8; 4],
    pub port: u16,
}

pub struct Datagram {
    pub sender: Endpoint,
    pub payload: Vec<u8>,
}

struct State<W> {
    port: Option<u16>,
    queue: VecDeque<Datagram>,
    // One receive waiter: a second registration replaces the first.
    recv_waiter: Option<W>,
    // Poll can register multiple waiters; each appears at most once.
    poll_waiters: Vec<W>,
    nonblocking: bool,
}

/// Shared UDP socket state. Forked descriptors refer to the same queue and
/// binding. This object tracks a port only; IP/interface filtering occurs elsewhere.
pub struct UdpSocket<G, W> {
    state: IrqMutex<State<W>, G>,
}

/// Port-to-socket registry. Dead `Weak` entries remain until that port is rebound.
/// Lock order for binding is table then socket state; delivery drops the table
/// lock before taking socket state and releases both before invoking `wake`.
pub struct UdpTable<G, W> {
    ports: IrqMutex<BTreeMap<u16, Weak<UdpSocket<G, W>>>, G>,
}

impl<G, W> Default for UdpTable<G, W> {
    fn default() -> Self {
        Self::new()
    }
}

impl<G, W> UdpTable<G, W> {
    pub const fn new() -> Self {
        Self {
            ports: IrqMutex::new(BTreeMap::new()),
        }
    }
}

impl<G: InterruptGuard, W: Copy + Eq> UdpTable<G, W> {
    /// Find the live socket bound to `port`, copy the payload, drop all locks,
    /// then invoke `wake` for every recorded waiter. Returns `true` if queued,
    /// `false` if no live socket is bound to `port`.
    pub fn deliver(
        &self,
        port: u16,
        sender: Endpoint,
        payload: &[u8],
        mut wake: impl FnMut(W),
    ) -> bool {
        let socket = self.ports.lock().get(&port).and_then(Weak::upgrade);
        let Some(socket) = socket else {
            return false;
        };
        let (recv_waiter, poll_waiters) = {
            let mut state = socket.state.lock();
            state.queue.push_back(Datagram {
                sender,
                payload: payload.to_vec(),
            });
            (
                state.recv_waiter.take(),
                core::mem::take(&mut state.poll_waiters),
            )
        };
        if let Some(waiter) = recv_waiter {
            wake(waiter);
        }
        for waiter in poll_waiters {
            wake(waiter);
        }
        true
    }
}

impl<G: InterruptGuard, W: Copy + Eq> UdpSocket<G, W> {
    pub fn new(nonblocking: bool) -> Arc<Self> {
        Arc::new(Self {
            state: IrqMutex::new(State {
                port: None,
                queue: VecDeque::new(),
                recv_waiter: None,
                poll_waiters: Vec::new(),
                nonblocking,
            }),
        })
    }

    /// Reserve a nonzero port if no live socket owns it. A socket can bind
    /// only once. Port zero is rejected; no ephemeral-port allocation exists.
    pub fn bind(self: &Arc<Self>, table: &UdpTable<G, W>, port: u16) -> bool {
        if port == 0 {
            return false;
        }
        let mut ports = table.ports.lock();
        if ports.get(&port).and_then(Weak::upgrade).is_some() {
            return false;
        }
        let mut state = self.state.lock();
        if state.port.is_some() {
            return false;
        }
        state.port = Some(port);
        ports.insert(port, Arc::downgrade(self));
        true
    }

    pub fn local_port(&self) -> Option<u16> {
        self.state.lock().port
    }

    pub fn is_nonblocking(&self) -> bool {
        self.state.lock().nonblocking
    }

    pub fn is_readable(&self) -> bool {
        !self.state.lock().queue.is_empty()
    }

    /// Remove one complete datagram from the front. An empty Vec payload is
    /// still a datagram; None means the queue was empty at this lock acquisition.
    pub fn pop(&self) -> Option<Datagram> {
        self.state.lock().queue.pop_front()
    }

    /// If the queue is empty, record the receiving waiter and return true.
    /// The caller coordinates registration with its scheduler-state change to
    /// avoid a missed wakeup.
    pub fn register_waiter_if_empty(&self, waiter: W) -> bool {
        let mut state = self.state.lock();
        if !state.queue.is_empty() {
            return false;
        }
        state.recv_waiter = Some(waiter);
        true
    }

    /// Register a unique poll waiter only while empty. A false result means
    /// data is already available.
    pub fn register_poll_waiter_if_empty(&self, waiter: W) -> bool {
        let mut state = self.state.lock();
        if !state.queue.is_empty() {
            return false;
        }
        if !state.poll_waiters.contains(&waiter) {
            state.poll_waiters.push(waiter);
        }
        true
    }

    pub fn remove_poll_waiter(&self, waiter: W) {
        self.state
            .lock()
            .poll_waiters
            .retain(|entry| *entry != waiter);
    }
}
