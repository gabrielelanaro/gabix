#![no_std]
//! Pi 2 hardware shared by the kernel and bootloader. Kernel startup and
//! credential-bearing network drivers belong to the kernel binary, not here.

pub mod board {
    pub mod early_console;
}

pub mod drivers {
    pub mod firmware;
    pub mod mmc {
        pub mod sdhci;
    }
    pub mod watchdog;
}
