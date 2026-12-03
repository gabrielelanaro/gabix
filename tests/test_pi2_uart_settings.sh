#!/bin/sh
# Test the real Pi UART divisor calculation on the host. Stub only the ARM
# hardware adapter, which cannot be compiled for the host architecture.
set -eu
repo_root=$(CDPATH= cd -- "$(dirname "$0")/.." && pwd)
tmp=$(mktemp -d "${TMPDIR:-/tmp}/gabix-uart-settings.XXXXXXXX")
trap 'rm -rf "$tmp"' EXIT

printf '%s\n' '#![no_std]' 'pub mod serial { pub trait Read {} pub trait Write {} }' > "$tmp/kernel.rs"
rustc --crate-name gabix_kernel --crate-type rlib "$tmp/kernel.rs" --out-dir "$tmp"
printf '%s\n' '#![no_std]' 'extern crate gabix_kernel;' \
    'pub mod drivers { pub mod serial { pub mod pl011 { pub struct Pl011; impl Pl011 { pub const fn new(_: usize) -> Self { Self } pub unsafe fn initialize(_: usize, _: u32, _: u32) {} } impl gabix_kernel::serial::Read for Pl011 {} impl gabix_kernel::serial::Write for Pl011 {} } } }' > "$tmp/arm.rs"
rustc --crate-name gabix_armv7 --crate-type rlib "$tmp/arm.rs" \
    --extern gabix_kernel="$tmp/libgabix_kernel.rlib" -L "$tmp" --out-dir "$tmp"
rustc --edition 2021 --test "$repo_root/crates/gabix-arm-pi2/src/drivers/serial/mod.rs" \
    --extern gabix_kernel="$tmp/libgabix_kernel.rlib" --extern gabix_armv7="$tmp/libgabix_armv7.rlib" \
    -L "$tmp" -o "$tmp/tests"
"$tmp/tests"
