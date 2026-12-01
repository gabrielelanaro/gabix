//! File-descriptor syscall handlers.
//!
//! Raw user slices below require accessible memory with suitable aliasing.
//! The numeric range check alone does not establish those requirements.
//! Regular-file writes modify the cached inode data; this path has no disk
//! writeback. File cursors belong to shared File objects, including after fork.

use super::socket::{active_tcp_recv, active_tcp_send, ACTIVE_TCP_FD};
use super::user::{is_low_half_range, read_user_path};
use crate::fs;
use crate::net::device as net_device;
use crate::println;
use crate::drivers::serial::uart16550 as serial;
use core::sync::atomic::Ordering;

const STANDARD_OUTPUT_FD: u64 = 1;
const STANDARD_ERROR_FD: u64 = 2;

pub(super) fn read(fd: u64, buffer_ptr: u64, length: u64) -> u64 {
    if !is_low_half_range(buffer_ptr, length) {
        println!(
            "[syscall] sys_read: bad user pointer buf=0x{:x} len={}",
            buffer_ptr, length
        );
        return u64::MAX;
    }

    let output = unsafe { core::slice::from_raw_parts_mut(buffer_ptr as *mut u8, length as usize) };
    if ACTIVE_TCP_FD.load(Ordering::Acquire) == fd {
        return active_tcp_recv(output) as u64;
    }
    if let Some(socket) = crate::task::with_current_fd_table(|table| table.get_tcp_socket(fd)) {
        loop {
            if let Some(count) = socket.read(output) {
                return count as u64;
            }
            crate::task::block_current_if(|pid| socket.register_recv_waiter(pid));
            crate::task::yield_now();
        }
    }

    let file = match crate::task::with_current_fd_table(|table| table.get(fd)) {
        Some(file) => file,
        None => return u64::MAX,
    };
    file.read(output) as u64
}

pub(super) fn write(fd: u64, buffer_ptr: u64, length: u64) -> u64 {
    if !is_low_half_range(buffer_ptr, length) {
        return u64::MAX;
    }
    let input = unsafe { core::slice::from_raw_parts(buffer_ptr as *const u8, length as usize) };

    if fd == STANDARD_OUTPUT_FD || fd == STANDARD_ERROR_FD {
        let mut serial = serial::SERIAL1.lock();
        for &byte in input {
            serial.write_byte(byte);
        }
        return length;
    }
    if ACTIVE_TCP_FD.load(Ordering::Acquire) == fd {
        return active_tcp_send(input)
            .map(|count| count as u64)
            .unwrap_or(u64::MAX);
    }
    if let Some(socket) = crate::task::with_current_fd_table(|table| table.get_tcp_socket(fd)) {
        let Some(segments) = socket.send(input) else {
            return u64::MAX;
        };
        if segments.into_iter().all(net_device::send_tcp) {
            return length;
        }
        return u64::MAX;
    }

    let file = match crate::task::with_current_fd_table(|table| table.get(fd)) {
        Some(file) => file,
        None => return u64::MAX,
    };
    file.write(input)
        .map(|count| count as u64)
        .unwrap_or(u64::MAX)
}

pub(super) fn close(fd: u64) -> u64 {
    if let Some(socket) = crate::task::with_current_fd_table(|table| table.get_tcp_socket(fd)) {
        if let Some(fin) = socket.close_segment() {
            if !net_device::send_tcp(fin) {
                return u64::MAX;
            }
            while !socket.is_closed() {
                crate::task::block_current_if(|pid| socket.register_close_waiter(pid));
                crate::task::yield_now();
            }
        }
    }
    if crate::task::with_current_fd_table(|table| table.close(fd)) {
        0
    } else {
        u64::MAX
    }
}

pub(super) fn open(name_ptr: u64) -> u64 {
    let Some(path) = read_user_path(name_ptr) else {
        return u64::MAX;
    };
    let Some(file) = fs::open(&path) else {
        return u64::MAX;
    };
    crate::task::with_current_fd_table(|table| table.open(file))
}
