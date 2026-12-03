use std::{env, path::PathBuf};

fn main() {
    let linker = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("../gabix-armv7/src/boot/linker.ld");
    println!("cargo::rerun-if-changed={}", linker.display());
    println!("cargo::rustc-link-arg-bin=gabix-arm-pi2=-T{}", linker.display());
    println!("cargo::rustc-link-arg-bin=gabix-arm-pi2=--defsym=KERNEL_BASE=0x100000");
}
