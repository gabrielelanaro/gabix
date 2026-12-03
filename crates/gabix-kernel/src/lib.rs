#![no_std]

extern crate alloc;

pub mod device;
pub mod elf;
pub mod fs;
pub mod io;
pub mod sync;
pub mod syscall;
pub mod loader_protocol;
pub mod boot_record;
pub mod memory;
pub mod net;

pub mod serial;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Platform {
    X86Qemu,
    ArmVirt,
    RaspberryPi2B,
}

/// First architecture-neutral kernel operation.
pub fn announce_boot(console: &mut impl serial::Write, platform: Platform) {
    console.write(platform.boot_message());
}

impl Platform {
    const fn boot_message(self) -> &'static [u8] {
        match self {
            Platform::X86Qemu => b"gabix x86_64 booting\n",
            Platform::ArmVirt => b"gabix arm virt booted\n",
            Platform::RaspberryPi2B => b"gabix raspi2b booted\n",
        }
    }
}
