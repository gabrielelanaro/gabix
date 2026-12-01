pub mod early_console;
pub mod startup;
pub mod platform;
mod memory_layout;
pub(crate) mod network;
mod syscall_hooks;
mod checks;
#[cfg(not(target_vendor = "qemu"))]
pub(crate) mod socket_hooks;
