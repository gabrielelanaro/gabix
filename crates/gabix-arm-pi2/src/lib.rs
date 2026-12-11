#![no_std]
//! Pi 2 hardware shared by the kernel and bootloader. Kernel startup and
//! credential-bearing network drivers belong to the kernel binary, not here.

pub mod drivers {
    pub mod firmware;
    pub mod serial;
    pub mod timer {
        pub mod bcm2835_system;
    }
    pub mod mmc {
        pub mod sdhci;
    }
    pub mod watchdog;
}
