use std::{env, path::PathBuf};

fn main() {
    let linker = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("../armv7/linker.ld");
    println!("cargo::rerun-if-changed={}", linker.display());
    let base = if env::var_os("CARGO_FEATURE_PI2B_DIRECT").is_some() {
        "0x8000"
    } else if env::var_os("CARGO_FEATURE_PI_HARDWARE").is_some() {
        "0x100000"
    } else {
        "0x10000"
    };
    println!("cargo::rustc-link-arg-bin=gabix-pi2=-T{}", linker.display());
    println!("cargo::rustc-link-arg-bin=gabix-pi2=--defsym=KERNEL_BASE={base}");
}
