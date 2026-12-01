use firmware::mailbox;
pub mod firmware;
pub(crate) mod mmc;
pub mod net;
pub mod timer;
pub mod usb;
pub(crate) mod watchdog;
#[cfg(not(target_vendor = "qemu"))]
pub mod gpu;
#[cfg(not(target_vendor = "qemu"))]
pub(crate) mod rng;
#[cfg(not(target_vendor = "qemu"))]
pub mod wifi;
