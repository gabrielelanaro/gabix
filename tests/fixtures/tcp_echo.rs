#![no_std]
#![no_main]

#[allow(dead_code)]
mod x86_common;
use x86_common::*;

#[no_mangle]
pub extern "C" fn _start() -> ! {
    let listener = syscall3(SYS_SOCKET, AF_INET, SOCK_STREAM, 0);
    if listener == u64::MAX {
        exit(10);
    }
    let address = SockAddrIn::new(8080, [0; 4]);
    if syscall3(SYS_BIND, listener, &address as *const _ as u64, 16) != 0 {
        exit(11);
    }
    if syscall2(SYS_LISTEN, listener, 4) != 0 {
        exit(12);
    }
    // The current descriptor table allocates from zero while stdout and
    // stderr remain syscall-layer conventions. Reserve descriptors 1 and 2
    // so accept returns a stream descriptor that does not collide with them.
    if syscall3(SYS_SOCKET, AF_INET, SOCK_STREAM, 0) == u64::MAX {
        exit(18);
    }
    if syscall3(SYS_SOCKET, AF_INET, SOCK_STREAM, 0) == u64::MAX {
        exit(19);
    }
    log(b"[tcp-echo] listening on 10.0.2.15:8080\n");

    let connection = syscall1(SYS_ACCEPT, listener);
    if connection == u64::MAX {
        exit(13);
    }
    log(b"[tcp-echo] accepted connection\n");

    let mut buffer = [0u8; 256];
    loop {
        let count = syscall3(
            SYS_READ,
            connection,
            buffer.as_mut_ptr() as u64,
            buffer.len() as u64,
        );
        if count == u64::MAX {
            exit(14);
        }
        if count == 0 {
            break;
        }
        let _ = syscall3(SYS_WRITE, connection, buffer.as_ptr() as u64, count);
        log(b"[tcp-echo] echoed payload\n");
    }
    let _ = syscall1(SYS_CLOSE, connection);
    let _ = syscall1(SYS_CLOSE, listener);
    log(b"[tcp-echo] peer FIN acknowledged; server FIN sent\n");
    exit(0)
}
