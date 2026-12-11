#![no_std]
#![no_main]

#[allow(dead_code)]
mod x86_common;
use x86_common::*;

const POLLIN: i16 = 1;

#[repr(C)]
struct PollFd { fd: i32, events: i16, revents: i16 }

#[no_mangle]
pub extern "C" fn _start() -> ! {
    let a = bind_socket(5555);
    let b = bind_socket(7777);
    log(b"[nonblocking] bound UDP ports 5555 and 7777\n");

    let mut watched = [
        PollFd { fd: a as i32, events: POLLIN, revents: 0 },
        PollFd { fd: b as i32, events: POLLIN, revents: 0 },
    ];
    let mut buffer = [0u8; 1472];
    let mut echoes = 0;
    let mut drained = 0;
    while echoes < 2 {
        let ready = syscall3(SYS_POLL, watched.as_mut_ptr() as u64, 2, u64::MAX);
        if ready == 0 || ready == u64::MAX { exit(20); }
        for item in &mut watched {
            if item.revents & POLLIN == 0 { continue; }
            loop {
                let mut peer = SockAddrIn::zero();
                let mut peer_len = 16u32;
                let count = syscall6(SYS_RECVFROM, item.fd as u64, buffer.as_mut_ptr() as u64, buffer.len() as u64, 0, &mut peer as *mut _ as u64, &mut peer_len as *mut _ as u64);
                if count == EAGAIN { drained += 1; break; }
                if count == u64::MAX || syscall6(SYS_SENDTO, item.fd as u64, buffer.as_ptr() as u64, count, 0, &peer as *const _ as u64, 16) != count { exit(21); }
                echoes += 1;
            }
        }
    }
    if drained < 2 { exit(22); }
    log(b"[nonblocking] poll woke for both sockets\n");
    log(b"[nonblocking] EAGAIN observed after draining each ready socket\n");
    exit(0)
}

fn bind_socket(port: u16) -> u64 {
    let fd = syscall3(SYS_SOCKET, AF_INET, SOCK_DGRAM | SOCK_NONBLOCK, 0);
    let local = SockAddrIn::new(port, [0; 4]);
    if fd == u64::MAX || syscall3(SYS_BIND, fd, &local as *const _ as u64, 16) != 0 { exit(10); }
    fd
}
