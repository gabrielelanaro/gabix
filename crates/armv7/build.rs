use std::env;
use std::path::PathBuf;

fn main() {
    println!("cargo::rerun-if-changed=linker.ld");
    let pi2b_direct = env::var_os("CARGO_FEATURE_PI2B_DIRECT").is_some();
    let virt = env::var_os("CARGO_FEATURE_VIRT").is_some();
    let board_base = match (pi2b_direct, virt) {
        (true, false) => "0x8000",
        (false, true) => "0x40010000",
        (true, true) => panic!("select one ARM board"),
        (false, false) => return,
    };
    let package = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap());
    let linker = package.join("linker.ld");
    println!(
        "cargo::rustc-link-arg-bin=gabix-armv7=-T{}",
        linker.display()
    );
    println!("cargo::rustc-link-arg-bin=gabix-armv7=--defsym=KERNEL_BASE={board_base}");
}
