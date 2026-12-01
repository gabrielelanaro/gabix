//! System call numbers shared by the Gabix targets.
pub const SYS_READ: u32 = 0;
pub const SYS_WRITE: u32 = 1;
pub const SYS_OPEN: u32 = 2;
pub const SYS_CLOSE: u32 = 3;
pub const SYS_GETPID: u32 = 39;
pub const SYS_SOCKET: u32 = 41;
pub const SYS_ACCEPT: u32 = 43;
pub const SYS_BIND: u32 = 49;
pub const SYS_LISTEN: u32 = 50;
pub const SYS_EXIT: u32 = 60;
pub const SYS_REBOOT: u32 = 169;
