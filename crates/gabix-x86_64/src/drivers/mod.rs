//! Hardware-independent device contracts and concrete x86 drivers.

pub use gabix_kernel::device::{BlockDevice, EthernetFrame, FrameDevice, MAX_ETHERNET_FRAME_LEN};

pub(crate) mod pci;
pub mod virtio;

#[cfg(target_vendor = "qemu")]
pub(crate) mod debug;
pub mod display;
pub mod interrupt;
pub mod reset;
pub mod serial;
pub mod timer;
