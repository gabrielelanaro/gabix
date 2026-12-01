#!/bin/sh

set -eu

[ "$#" -eq 1 ] || { echo "expected one build target" >&2; exit 2; }

script_dir=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
repo_root=$(CDPATH= cd -- "$script_dir/.." && pwd)
platform=$1
manifest="$repo_root/crates/gabix-arm-pi2/Cargo.toml"
linker_script="$repo_root/crates/gabix-armv7/src/boot/linker.ld"
profile=${GABIX_ARM_PROFILE:-debug}
if [ "$profile" != "debug" ] && [ "$profile" != "release" ]; then
    echo "GABIX_ARM_PROFILE must be debug or release" >&2
    exit 2
fi
binary=pi2-board-check
kernel_base=
case "$platform" in
    virt)
        manifest="$repo_root/crates/gabix-arm-virt/Cargo.toml"
        binary=gabix-arm-virt
        feature=
        image_name=kernel-virt.img
        ;;
    raspi2b)
        feature=
        image_name=kernel-raspi2b.img
        ;;
    raspi2b-lifecycle)
        feature=pi-lifecycle
        image_name=kernel-raspi2b-lifecycle.img
        ;;
    raspi2b-uart-user)
        feature=pi-uart-user
        image_name=kernel-raspi2b-uart-user.img
        ;;
    pi2-loader|pi2-uart-loader)
        feature=
        binary=pi2-ab-bootloader
        image_name=kernel-pi2-loader.img
        ;;
    pi2-loader-trial)
        GABIX_TRIAL_LOADER=$(sh "$script_dir/build-arm.sh" pi2-ab-bootloader | tail -1)
        export GABIX_TRIAL_LOADER
        kernel_base=0x00100000
        feature=
        binary=pi2-loader-trial
        image_name=kernel-pi2-loader-trial.img
        ;;
    pi2-sd-loader|pi2-ab-bootloader)
        feature=pi-sd-loader
        binary=pi2-ab-bootloader
        image_name=kernel-$platform.img
        ;;
    gabix-arm-pi2|pi2-wifi-dev)
        binary=gabix-arm-pi2
        feature=pi-sd-transfer
        image_name=gabix-arm-pi2.img
        . "$script_dir/prepare-pi2-wifi-env.sh"
        if [ "$platform" = pi2-wifi-dev ]; then
            feature=pi-ram-probes
            image_name=kernel-pi2-wifi-dev.img
        fi
        if [ "${GABIX_PI_FRAME_LOSS_TEST:-0}" = 1 ]; then
            feature=$feature,pi-frame-loss-test
        fi
        GABIX_PI_MANAGEMENT_KEY=${GABIX_PI_MANAGEMENT_KEY:-$HOME/.config/gabix/pi2-management.key}
        export GABIX_PI_MANAGEMENT_KEY
        if [ ! -f "$GABIX_PI_MANAGEMENT_KEY" ]; then
            echo "Missing private management key: $GABIX_PI_MANAGEMENT_KEY" >&2
            exit 1
        fi
        ;;
    pi2-sd-check)
        kernel_base=0x00100000
        feature=pi-hardware
        binary=pi2-sd-check
        image_name=kernel-pi2-sd-check.img
        ;;
    pi2-dev)
        feature=pi-hardware,pi-uart-user
        image_name=kernel-pi2-dev.img
        ;;
    pi2-network-dev)
        feature=pi-network-dev
        image_name=kernel-pi2-network-dev.img
        ;;
    pi2-network-pre-timer-probe)
        feature=pi-network-pre-timer-probe
        image_name=kernel-pi2-network-pre-timer-probe.img
        ;;
    pi2-network-no-irq-dev)
        feature=pi-network-no-irq-dev
        image_name=kernel-pi2-network-no-irq-dev.img
        ;;
    *) echo "unknown ARM build target: $platform" >&2; exit 2 ;;
esac
case "$binary" in
    gabix-arm-virt|gabix-arm-pi2) ;;
    *) feature=${feature:+$feature,}pi-tools ;;
esac
rust_sysroot=$(rustc --print sysroot)
rust_host=$(rustc -vV | sed -n 's/^host: //p')
llvm_objcopy="$rust_sysroot/lib/rustlib/$rust_host/bin/llvm-objcopy"
build_root=${CARGO_TARGET_DIR:-"$repo_root/target/arm-legacy"}
elf="$build_root/armv7a-none-eabihf/$profile/$binary"
image="$build_root/armv7a-none-eabihf/$profile/$image_name"

if [ ! -x "$llvm_objcopy" ]; then
    echo "llvm-objcopy was not found in the active Rust toolchain" >&2
    exit 1
fi

set -- cargo build \
    --target-dir "$build_root" \
    --manifest-path "$manifest" \
    --target armv7a-none-eabihf \
    --bin "$binary" \
    --no-default-features
if [ "$profile" = "release" ]; then
    set -- "$@" --release
fi
if [ -n "$feature" ]; then
    set -- "$@" --features "$feature"
fi
rustflags="-C relocation-model=static"
if [ -n "$kernel_base" ]; then
    rustflags="$rustflags -C link-arg=-T$linker_script -C link-arg=--defsym=KERNEL_BASE=$kernel_base"
fi
RUSTFLAGS="$rustflags" "$@"

"$llvm_objcopy" -O binary "$elf" "$image"
printf '%s\n' "$image"
