use std::{env, path::PathBuf};

fn main() {
    let linker = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("../gabix-armv7/src/boot/linker.ld");
    println!("cargo::rerun-if-changed={}", linker.display());
    println!("cargo::rustc-link-arg-bin=pi2-ab-bootloader=-T{}", linker.display());
    println!("cargo::rustc-link-arg-bin=pi2-ab-bootloader=--defsym=KERNEL_BASE=0x8000");
    println!("cargo::rustc-link-arg-bin=gabix-arm-pi2=-T{}", linker.display());
    println!("cargo::rustc-link-arg-bin=gabix-arm-pi2=--defsym=KERNEL_BASE=0x100000");
    let base = if env::var_os("CARGO_FEATURE_PI_HARDWARE").is_some() { "0x100000" } else { "0x10000" };
    println!("cargo::rustc-link-arg-bin=pi2-board-check=-T{}", linker.display());
    println!("cargo::rustc-link-arg-bin=pi2-board-check=--defsym=KERNEL_BASE={base}");
}
