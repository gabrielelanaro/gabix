#![no_std]
#![no_main]

#[allow(dead_code)]
mod x86_common;
use x86_common::*;

#[no_mangle]
pub extern "C" fn _start() -> ! {
    let fd = syscall3(SYS_SOCKET, AF_INET, SOCK_STREAM, 0);
    if fd == u64::MAX {
        exit(10);
    }

    let peer = SockAddrIn::new(8080, [10, 0, 2, 2]);
    if syscall3(SYS_CONNECT, fd, &peer as *const _ as u64, 16) != 0 {
        exit(11);
    }

    let payload = b"retransmit-me";
    if syscall3(SYS_WRITE, fd, payload.as_ptr() as u64, payload.len() as u64)
        != payload.len() as u64
    {
        exit(12);
    }

    let mut reply = [0u8; 1];
    if syscall3(SYS_READ, fd, reply.as_mut_ptr() as u64, 1) != 1 || reply[0] != b'!' {
        exit(13);
    }

    log(b"[tcp-client] response arrived after retransmit\n");
    exit(0)
}
