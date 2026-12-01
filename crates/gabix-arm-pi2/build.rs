use std::{env, path::PathBuf};

fn main() {
    let linker = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("../gabix-armv7/src/boot/linker.ld");
    println!("cargo::rerun-if-changed={}", linker.display());
    println!("cargo::rustc-link-arg-bin=pi2-ab-bootloader=-T{}", linker.display());
    println!("cargo::rustc-link-arg-bin=pi2-ab-bootloader=--defsym=KERNEL_BASE=0x8000");
    println!("cargo::rustc-link-arg-bin=gabix-arm-pi2=-T{}", linker.display());
    let base = if env::var("CARGO_CFG_TARGET_VENDOR").as_deref() == Ok("qemu") { "0x10000" } else { "0x100000" };
    println!("cargo::rustc-link-arg-bin=gabix-arm-pi2=--defsym=KERNEL_BASE={base}");
}
