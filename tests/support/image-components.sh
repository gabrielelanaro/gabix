# Internal helpers for test builds. The caller supplies repo_root and support_dir.

# Publish a download only after curl and any checksum check succeed.
cache_file() (
    destination=$1
    [ ! -s "$destination" ] || return 0
    mkdir -p "$(dirname "$destination")"
    partial=$(mktemp "$destination.XXXXXX")
    trap 'rm -f "$partial"' EXIT
    curl -fLsS --retry 3 "$2" -o "$partial"
    [ -s "$partial" ]
    if [ "$#" -eq 3 ]; then
        python3 -c 'import hashlib, pathlib, sys
if hashlib.sha256(pathlib.Path(sys.argv[1]).read_bytes()).hexdigest() != sys.argv[2]:
    sys.exit("Downloaded firmware checksum mismatch")' "$partial" "$3"
    fi
    mv "$partial" "$destination"
)

radio_firmware() {
    if [ -z "${GABIX_WIFI_FIRMWARE:-}" ]; then
        GABIX_WIFI_FIRMWARE="$repo_root/target/linux-firmware-20240909/rtl8192cufw_TMSC.bin"
        cache_file "$GABIX_WIFI_FIRMWARE" \
            "https://gitlab.com/kernel-firmware/linux-firmware/-/raw/20240909/rtlwifi/rtl8192cufw_TMSC.bin" \
            c083f2db36ef33d0ffffc979aba1d40f55fa9dc38dce50f26e0108a21c080286
    fi
    export GABIX_WIFI_FIRMWARE
}

arm_kernel() (
    [ "$#" -eq 1 ] || { echo "expected one build target" >&2; exit 2; }

    platform=$1
    manifest="$repo_root/crates/gabix-arm-pi2/Cargo.toml"
    linker_script="$repo_root/crates/gabix-armv7/src/boot/linker.ld"
    profile=${GABIX_ARM_PROFILE:-debug}
    if [ "$profile" != "debug" ] && [ "$profile" != "release" ]; then
        echo "GABIX_ARM_PROFILE must be debug or release" >&2
        exit 2
    fi
    binary=gabix-arm-pi2
    kind=bin
    kernel_base=
    target=armv7a-none-eabihf
    case "$platform" in
        virt)
            manifest="$repo_root/crates/gabix-arm-virt/Cargo.toml"
            binary=gabix-arm-virt
            image_name=kernel-virt.img
            ;;
        raspi2b)
            target="$repo_root/crates/gabix-arm-pi2/armv7a-raspi2b-qemu.json"
            image_name=kernel-raspi2b.img
            # Never embed the developer's production key in a QEMU fixture.
            if [ -n "${GABIX_QEMU_MANAGEMENT_KEY:-}" ]; then
                GABIX_PI_MANAGEMENT_KEY=$GABIX_QEMU_MANAGEMENT_KEY
            else
                fixture_dir=$(mktemp -d "${TMPDIR:-/tmp}/gabix-qemu-key.XXXXXXXX")
                trap 'rm -rf "$fixture_dir"' EXIT
                GABIX_PI_MANAGEMENT_KEY=$fixture_dir/management.key
                dd if=/dev/urandom of="$GABIX_PI_MANAGEMENT_KEY" bs=32 count=1 2>/dev/null
            fi
            export GABIX_PI_MANAGEMENT_KEY
            ;;
        pi2-ab-bootloader)
            manifest="$repo_root/crates/pi2-ab-bootloader/Cargo.toml"
            binary=pi2-ab-bootloader
            image_name=kernel-$platform.img
            ;;
        gabix-arm-pi2)
            binary=gabix-arm-pi2
            image_name=gabix-arm-pi2.img
            radio_firmware
            . "$support_dir/prepare-pi2-wifi-env.sh"
            GABIX_PI_MANAGEMENT_KEY=${GABIX_PI_MANAGEMENT_KEY:-$HOME/.config/gabix/pi2-management.key}
            export GABIX_PI_MANAGEMENT_KEY
            if [ ! -f "$GABIX_PI_MANAGEMENT_KEY" ]; then
                echo "Missing private management key: $GABIX_PI_MANAGEMENT_KEY" >&2
                exit 1
            fi
            ;;
        pi2-sd-check)
            kernel_base=0x00100000
            kind=example
            binary=pi2-sd-check
            image_name=kernel-pi2-sd-check.img
            ;;
        *) echo "unknown ARM build target: $platform" >&2; exit 2 ;;
    esac
    rust_sysroot=$(rustc --print sysroot)
    rust_host=$(rustc -vV | sed -n 's/^host: //p')
    llvm_objcopy="$rust_sysroot/lib/rustlib/$rust_host/bin/llvm-objcopy"
    build_root=${CARGO_TARGET_DIR:-"$repo_root/target/arm-legacy"}
    target_name=${target##*/}
    output="$build_root/${target_name%.json}/$profile"
    elf="$output/$binary"
    if [ "$kind" = example ]; then elf="$output/examples/$binary"; fi
    image="$output/$image_name"

    if [ ! -x "$llvm_objcopy" ]; then
        echo "llvm-objcopy was not found in the active Rust toolchain" >&2
        exit 1
    fi

    set -- cargo build \
        --target-dir "$build_root" \
        --manifest-path "$manifest" \
        --target "$target" \
        "--$kind" "$binary"
    if [ "$profile" = "release" ]; then
        set -- "$@" --release
    fi
    rustflags="-C relocation-model=static"
    if [ -n "$kernel_base" ]; then
        rustflags="$rustflags -C link-arg=-T$linker_script -C link-arg=--defsym=KERNEL_BASE=$kernel_base"
    fi
    RUSTFLAGS="$rustflags" "$@"

    # QEMU -kernel loads ELF at its linked address. A raw -kernel image would
    # instead be placed at 0x10000, overlapping the loader's handoff memory.
    if [ "$platform" = raspi2b ]; then
        printf '%s\n' "$elf"
    else
        "$llvm_objcopy" -O binary "$elf" "$image"
        printf '%s\n' "$image"
    fi
)

create_root_fs() (
    disk=$1
    mkfs_ext2=$(find_e2fs_tool mkfs.ext2)
    mkdir -p "$(dirname "$disk")"
    # Start with a new, empty filesystem; never populate it with test fixtures.
    rm -f "$disk"
    truncate -s 1M "$disk"
    "$mkfs_ext2" -F "$disk" >&2
    printf '%s\n' "$disk"
)

find_e2fs_tool() (
    tool=$1
    brew_sbin=
    if command -v brew >/dev/null 2>&1; then
        brew_sbin="$(brew --prefix e2fsprogs 2>/dev/null)/sbin"
    fi
    command -v "$tool" || command -v "/usr/sbin/$tool" ||
        command -v "$brew_sbin/$tool" || {
            echo "$tool not found; install e2fsprogs" >&2
            exit 1
        }
)
