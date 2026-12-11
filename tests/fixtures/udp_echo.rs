#![no_std]
#![no_main]

#[allow(dead_code)]
mod x86_common;
use x86_common::*;

#[no_mangle]
pub extern "C" fn _start() -> ! {
    let fd = syscall3(SYS_SOCKET, AF_INET, SOCK_DGRAM, 0);
    let local = SockAddrIn::new(5555, [0; 4]);
    if fd == u64::MAX || syscall3(SYS_BIND, fd, &local as *const _ as u64, 16) != 0 { exit(10); }
    log(b"[echo_server] bound UDP port 5555\n");
    let mut buffer = [0u8; 1472];
    for _ in 0..2 {
        let mut peer = SockAddrIn::zero();
        let mut peer_len: u32 = 16;
        let count = syscall6(SYS_RECVFROM, fd, buffer.as_mut_ptr() as u64, buffer.len() as u64, 0, &mut peer as *mut _ as u64, &mut peer_len as *mut _ as u64);
        if count == u64::MAX || syscall6(SYS_SENDTO, fd, buffer.as_ptr() as u64, count, 0, &peer as *const _ as u64, 16) != count { exit(11); }
    }
    log(b"[echo_server] echoed two datagrams from ring 3\n"); exit(0)
}
