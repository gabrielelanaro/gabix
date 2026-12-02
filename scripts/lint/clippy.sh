#!/bin/sh
set -eu
cd "$(dirname "$0")/../.."

# Compile-only inputs: lint must neither read real credentials nor produce a flashable image.
cache="$PWD/target/lint-clippy"
mkdir -p "$cache"
input="$cache/placeholder.bin"
if [ ! -f "$input" ]; then dd if=/dev/zero of="$input" bs=32 count=1 2>/dev/null; fi
export GABIX_WIFI_SSID=lint GABIX_WIFI_FIRMWARE="$input" GABIX_WIFI_PMK_FILE="$input"
export GABIX_PI_MANAGEMENT_KEY="$input" GABIX_TRIAL_LOADER="$input"

check() {
    cargo clippy --locked --no-deps --message-format=short --target-dir "$cache" "$@"
}
check --workspace --exclude gabix-x86_64 --target armv7a-none-eabihf --lib --bins --examples
check -p gabix-arm-pi2 --target crates/gabix-arm-pi2/armv7a-raspi2b-qemu.json --bin gabix-arm-pi2
check -p gabix-x86_64 --target crates/gabix-x86_64/x86_64-gabix.json
check -p gabix-x86_64 --target crates/gabix-x86_64/x86_64-gabix-qemu.json

# gabix-kernel tests use the host's std. Select the same toolchain but leave
# the workspace directory to avoid its bare-metal Cargo build-std config.
manifest="$PWD/Cargo.toml"
export CLIPPY_CONF_DIR="$PWD"
export RUSTUP_TOOLCHAIN="$(rustup show active-toolchain | awk '{print $1}')"
host=$(rustc -vV | sed -n 's/^host: //p')
(cd / && check --manifest-path "$manifest" -p gabix-kernel --target "$host" --tests)
