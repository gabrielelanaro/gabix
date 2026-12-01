#![no_std]
#![feature(alloc_error_handler)]

extern crate alloc;

pub mod board;
mod drivers;
#[cfg(feature = "pi-sd-transfer")]
mod boot;
#[cfg(feature = "pi-sd-transfer")]
mod diagnostics;
#[cfg(feature = "pi-sd-transfer")]
mod management;
#[cfg(feature = "pi-sd-transfer")]
mod update;
#[cfg(feature = "pi-uart-user")]
mod user_program;
