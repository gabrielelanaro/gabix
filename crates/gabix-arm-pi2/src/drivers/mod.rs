pub(crate) use gabix_arm_pi2::drivers::watchdog;

pub(crate) mod mmc;
pub mod net;
pub mod timer;
pub(crate) mod usb;
#[cfg(not(target_vendor = "qemu"))]
pub mod gpu;
#[cfg(not(target_vendor = "qemu"))]
pub(crate) mod rng;
#[cfg(not(target_vendor = "qemu"))]
pub mod wifi;
