#!/bin/sh

set -eu

if [ "$#" -gt 1 ]; then
    echo "usage: $0 [output-payload]" >&2
    exit 2
fi

script_dir=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
repo_root=$(CDPATH= cd -- "$script_dir/../../.." && pwd)
output=${1:-"$repo_root/target/pi2-lan9512-configure-probe.img"}
mkdir -p "$(dirname "$output")"

rust_sysroot=$(rustc --print sysroot)
rust_host=$(rustc -vV | sed -n 's/^host: //p')
llvm_objcopy="$rust_sysroot/lib/rustlib/$rust_host/bin/llvm-objcopy"
build_root=${CARGO_TARGET_DIR:-"$repo_root/target/arm-legacy"}
elf="$build_root/armv7a-none-eabihf/release/pi2-lan9512-configure-probe"

RUSTFLAGS="-C relocation-model=static -C link-arg=-T$repo_root/crates/gabix-armv7/linker.ld -C link-arg=--defsym=KERNEL_BASE=0x00100000" \
    cargo build \
        --target-dir "$build_root" \
        --manifest-path "$repo_root/crates/gabix-arm-pi2/Cargo.toml" \
        --target armv7a-none-eabihf \
        --bin pi2-lan9512-configure-probe \
        --release \
        --features pi-tools --no-default-features \
        --features pi-hardware

"$llvm_objcopy" -O binary "$elf" "$output"
printf '%s\n' "$output"
