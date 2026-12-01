use super::usb;
#[cfg(not(target_vendor = "qemu"))]
use super::{wifi::rtl8188cu, rng::bcm2835 as random};
pub(crate) mod lan9512;
pub(crate) mod rndis;
pub(crate) mod usb_adapters;
#[cfg(not(target_vendor = "qemu"))]
pub(crate) mod wifi_station;
