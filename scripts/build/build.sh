#!/bin/sh
set -eu

script_dir=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
repo_root=$(CDPATH= cd -- "$script_dir/../.." && pwd)

usage() {
    cat <<'HELP'
Usage: sh scripts/build/build.sh [target] [arguments]
  flash /dev/diskN            Build and write the Pi SD card on macOS
  pi2-image [output.img]      Build a verified Pi 2 SD image (default)
  gabix-arm-pi2 | virt | raspi2b | pi2-ab-bootloader
                             Build an ARM kernel or bootloader
  x86_64                     Build the x86 boot image
  arm-user source [elf]      Build an ARM user program
  arm-disk source output     Make an ARM test disk
  x86-disk [source [output]] Make an x86 test disk
  wifi-check [output] | pi2-sd-check | pi2-loader-trial
                             Build a Pi hardware diagnostic
HELP
}


main() {
    target=${1:-pi2-image}
    if [ "$#" -gt 0 ]; then shift; fi
    case "$target" in
        -h|--help) usage ;;
        x86_64) cd "$repo_root"; exec cargo bootimage "$@" ;;
        flash) flash "$@" ;;
        arm-user) arm_user "$@" ;;
        arm-disk) arm_disk "$@" ;;
        x86-disk) x86_disk "$@" ;;
        pi2-image) pi2_image "$@" ;;
        wifi-check) wifi_check "$@" ;;
        virt|raspi2b|pi2-loader-trial|pi2-sd-loader|pi2-ab-bootloader|gabix-arm-pi2|pi2-sd-check)
            arm_kernel "$target" "$@" ;;
        *) usage >&2; exit 2 ;;
    esac
}

flash() (
    [ "$#" -eq 1 ] || { usage >&2; exit 2; }
    disk=$1
    case "$disk" in /dev/disk*) ;; *) echo "Expected /dev/diskN" >&2; exit 2 ;; esac
    case "${disk#/dev/disk}" in ''|*[!0-9]*) echo "Select a whole disk" >&2; exit 2 ;; esac

    check_card() {
        diskutil info -plist "$disk" | python3 -c '
import plistlib, sys
d = plistlib.loads(sys.stdin.buffer.read())
if (d.get("Whole") is not True or d.get("Internal") is not False
        or d.get("VirtualOrPhysical") != "Physical" or d.get("Writable") is not True):
    sys.exit("Select a writable external physical disk.")
print(d["MediaName"], d["TotalSize"], "bytes")
'
    }
    card=$(check_card)
    image=$(pi2_image)
    printf 'Erase %s (%s) and write Gabix? Type %s to confirm: ' "$disk" "$card" "$disk" >&2
    read -r answer && [ "$answer" = "$disk" ] || exit 1
    [ "$(check_card)" = "$card" ] || { echo "Selected disk changed" >&2; exit 1; }
    diskutil unmountDisk "$disk"
    sudo dd if="$image" of="/dev/r${disk#/dev/}" bs=4m
    sync
    diskutil eject "$disk"
)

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

arm_disk() (
    if [ "$#" -ne 2 ]; then
        echo "usage: $0 arm-disk <arm-fixture-source> <output-image>" >&2
        exit 2
    fi

    fixture=$1
    disk=$2

    x86_disk tests/fixtures/hello.rs "$disk" >/dev/null

    debugfs=$(command -v debugfs || command -v /usr/sbin/debugfs ||
        { command -v brew >/dev/null 2>&1 && brew --prefix e2fsprogs 2>/dev/null | xargs -I{} printf '%s/sbin/debugfs' '{}'; } || true)
    if [ -z "$debugfs" ]; then
        echo "debugfs not found" >&2
        exit 1
    fi

    fixture_elf=$(mktemp /tmp/mini-os-arm-init.XXXXXX)
    rustc \
        --target armv7a-none-eabihf \
        --edition 2021 \
        -C panic=abort \
        -C relocation-model=static \
        -C link-arg=-T"$repo_root/tests/fixtures/armv7-user.ld" \
        -C link-arg=-z \
        -C link-arg=max-page-size=0x1000 \
        -o "$fixture_elf" \
        "$repo_root/$fixture"

    printf 'rm /init.elf\nwrite %s /init.elf\nquit\n' "$fixture_elf" \
        | "$debugfs" -w "$disk" >/dev/null 2>&1
    rm -f "$fixture_elf"

    printf '%s\n' "$disk"
)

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
            ;;
        pi2-loader-trial)
            GABIX_TRIAL_LOADER=$(arm_kernel pi2-ab-bootloader | tail -1)
            export GABIX_TRIAL_LOADER
            kernel_base=0x00100000
            kind=example
            binary=pi2-loader-trial
            image_name=kernel-pi2-loader-trial.img
            ;;
        pi2-sd-loader|pi2-ab-bootloader)
            binary=pi2-ab-bootloader
            image_name=kernel-$platform.img
            ;;
        gabix-arm-pi2)
            binary=gabix-arm-pi2
            image_name=gabix-arm-pi2.img
            radio_firmware
            . "$script_dir/prepare-pi2-wifi-env.sh"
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

    "$llvm_objcopy" -O binary "$elf" "$image"
    printf '%s\n' "$image"
)

arm_user() (
    if [ "$#" -lt 1 ] || [ "$#" -gt 2 ]; then
        echo "usage: $0 arm-user <user-source.rs> [output.elf]" >&2
        exit 2
    fi

    source_path=$1
    source_name=$(basename "$source_path" .rs)
    output=${2:-$repo_root/target/$source_name.elf}

    case "$source_path" in
        /*) ;;
        *) source_path=$repo_root/$source_path ;;
    esac

    mkdir -p "$(dirname "$output")"
    rustc \
        --target armv7a-none-eabihf \
        --edition 2021 \
        -C panic=abort \
        -C relocation-model=static \
        -C opt-level=s \
        -C strip=symbols \
        -C link-arg=-T"$repo_root/tests/fixtures/armv7-user.ld" \
        -C link-arg=-z \
        -C link-arg=max-page-size=0x1000 \
        -o "$output" \
        "$source_path"

    printf '%s\n' "$output"
)

pi2_image() (
    umask 077

    output=${1:-"$repo_root/target/gabix-arm-pi2.img"}
    firmware_revision=8881141ab778862ce3750d5854c43f0ebb567494
    boot_start=16384
    root_start=147456
    temporary=$(mktemp -d /tmp/gabix-arm-pi2-image.XXXXXX)

    cleanup() {
        rm -rf "$temporary"
    }
    trap cleanup EXIT INT TERM

    mkdir -p "$(dirname "$output")"
    kernel=$(arm_kernel gabix-arm-pi2)
    loader=$(arm_kernel pi2-ab-bootloader)
    root="$temporary/root.ext2"
    arm_disk tests/fixtures/arm_syscall.rs "$root" >/dev/null

    if [ -n "${PI_FIRMWARE_DIR:-}" ]; then
        firmware_dir=$PI_FIRMWARE_DIR
    else
        firmware_dir="$repo_root/target/pi-firmware-$firmware_revision"
        mkdir -p "$firmware_dir"
        for name in bootcode.bin start.elf fixup.dat; do
            cache_file "$firmware_dir/$name" \
                "https://raw.githubusercontent.com/raspberrypi/firmware/$firmware_revision/boot/$name"
        done
    fi

    for name in bootcode.bin start.elf fixup.dat; do
        if [ ! -s "$firmware_dir/$name" ]; then
            echo "missing Raspberry Pi firmware file: $firmware_dir/$name" >&2
            exit 1
        fi
    done

    boot="$temporary/boot.fat16"
    python3 "$script_dir/make-fat16.py" "$boot" "$boot_start" \
        "BOOTCODE.BIN=$firmware_dir/bootcode.bin" \
        "START.ELF=$firmware_dir/start.elf" \
        "FIXUP.DAT=$firmware_dir/fixup.dat" \
        "KERNEL7.IMG=$loader" \
        "CONFIG.TXT=$repo_root/crates/gabix-arm-pi2/boot/config.txt"

    python3 "$script_dir/pi2_partition.py" "$kernel" "$temporary/slots"
    private_image=$(mktemp "$(dirname "$output")/.gabix-arm-pi2.XXXXXX")
    trap 'rm -rf "$temporary"; rm -f "$private_image"' EXIT INT TERM
    python3 "$script_dir/assemble-mbr.py" "$private_image" \
        "0x0e:$boot_start:$boot" \
        "0x83:$root_start:$root" \
        "0xda:4882432:$temporary/slots"
    python3 "$script_dir/verify-pi2-image.py" "$private_image" >/dev/null
    mv -f "$private_image" "$output"
    printf '%s\n' "$output"
)

wifi_check() (
    if [ "$#" -gt 1 ]; then
        echo "usage: $0 wifi-check [output-payload]" >&2
        exit 2
    fi

    output=${1:-"$repo_root/target/pi2-wifi-check.img"}
    mkdir -p "$(dirname "$output")"

    rust_sysroot=$(rustc --print sysroot)
    rust_host=$(rustc -vV | sed -n 's/^host: //p')
    llvm_objcopy="$rust_sysroot/lib/rustlib/$rust_host/bin/llvm-objcopy"
    build_root=${CARGO_TARGET_DIR:-"$repo_root/target/arm-legacy"}

    : "${GABIX_WIFI_FIRMWARE:?Set GABIX_WIFI_FIRMWARE to the chipset firmware file}"
    export GABIX_WIFI_FIRMWARE
    if [ "${GABIX_WIFI_STAGE:-}" = wpa ]; then
        . "$script_dir/prepare-pi2-wifi-env.sh"
        build_root="$CARGO_TARGET_DIR"
    else
        # The unauthenticated radio checks never use a WPA key.
        export GABIX_WIFI_PMK_FILE=/dev/null
    fi
    elf="$build_root/armv7a-none-eabihf/release/examples/pi2-wifi-check"
    RUSTFLAGS="-C relocation-model=static -C link-arg=-T$repo_root/crates/gabix-armv7/src/boot/linker.ld -C link-arg=--defsym=KERNEL_BASE=0x00100000" \
        cargo build \
            --target-dir "$build_root" \
            --manifest-path "$repo_root/crates/gabix-arm-pi2/Cargo.toml" \
            --target armv7a-none-eabihf \
            --example pi2-wifi-check \
            --release

    umask 077
    "$llvm_objcopy" -O binary "$elf" "$output"
    chmod 600 "$output"
    printf '%s\n' "$output"
)

x86_disk() (
    INIT_SOURCE=${1:-tests/fixtures/hello.rs}
    DISK_IMG=${2:-disk.img}
    SIZE_MB=1

    # Find mkfs.ext2 and debugfs — keg-only on macOS (brew install e2fsprogs).
    E2SPROGS_SBIN=""
    if command -v brew >/dev/null 2>&1; then
        E2SPROGS_SBIN="$(brew --prefix e2fsprogs 2>/dev/null)/sbin"
    fi
    MKFS_EXT2=$(command -v mkfs.ext2 || \
                command -v mke2fs || \
                command -v "$E2SPROGS_SBIN/mkfs.ext2" || \
                command -v /usr/sbin/mkfs.ext2 || \
                true)
    DEBUGFS=$(command -v debugfs || \
              command -v "$E2SPROGS_SBIN/debugfs" || \
              command -v /usr/sbin/debugfs || \
              true)

    if [ -z "$MKFS_EXT2" ]; then
        echo "mkfs.ext2 not found." >&2
        echo "On macOS: brew install e2fsprogs" >&2
        exit 1
    fi
    if [ -z "$DEBUGFS" ]; then
        echo "debugfs not found." >&2
        echo "On macOS: brew install e2fsprogs" >&2
        exit 1
    fi

    # Create the file (sparse, all zeros), then format as ext2.
    truncate -s "${SIZE_MB}M" "$DISK_IMG"
    "$MKFS_EXT2" -F "$DISK_IMG" 2>&1 | grep -E '(ext2|blocks|inodes)' | head -5

    # Lesson 14: write hello.txt and secret.txt into the ext2 filesystem.
    HELLO_SRC=$(mktemp /tmp/mini-os-hello.XXXXXX.txt)
    SECRET_SRC=$(mktemp /tmp/mini-os-secret.XXXXXX.txt)
    KNOWN_SRC=$(mktemp /tmp/mini-os-known.XXXXXX.bin)
    echo "hello from disk" > "$HELLO_SRC"
    echo "top secret" > "$SECRET_SRC"
    printf 'gabix-known-disk-data\n' > "$KNOWN_SRC"
    printf 'write %s /hello.txt\nwrite %s /secret.txt\nwrite %s /known-block.bin\nquit\n' \
        "$HELLO_SRC" "$SECRET_SRC" "$KNOWN_SRC" \
        | "$DEBUGFS" -w "$DISK_IMG" 2>&1 | grep -E '(inode|error)' || true
    rm -f "$HELLO_SRC" "$SECRET_SRC" "$KNOWN_SRC"

    # Cross-compile a user program and write it to the disk. Two rustc flags matter:
    #   --target x86_64-unknown-none   → bare-metal ELF, no host OS ABI
    #   -C relocation-model=static     → ET_EXEC (fixed addresses), not PIE
    # Without -C relocation-model=static, rustc emits ET_DYN, which would force
    # the loader to handle dynamic relocations. We skip that.
    if ! rustup target list --installed 2>/dev/null | grep -q '^x86_64-unknown-none$'; then
        echo "x86_64-unknown-none Rust target not installed." >&2
        echo "Run: rustup target add x86_64-unknown-none" >&2
        exit 1
    fi

    # /hello.elf is a normal executable used by execve coverage. /init.elf is
    # selected by the caller and is the only program the kernel starts directly.
    FIXTURES="tests/fixtures/hello.rs:/hello.elf
$INIT_SOURCE:/init.elf"

    for entry in $FIXTURES; do
        src=${entry%%:*}
        dest=${entry##*:}
        src_path="$repo_root/$src"

        if [ ! -f "$src_path" ]; then
            echo "[make-disk] missing fixture: $src_path" >&2
            exit 1
        fi

        elf=$(mktemp /tmp/mini-os-fixture-XXXXXX.elf)
        rustc --target x86_64-unknown-none --edition 2021 \
              -C relocation-model=static \
              -C opt-level=s -C strip=symbols \
              -o "$elf" "$src_path"

        file_info=$(file "$elf")
        case "$file_info" in
            *"ELF 64-bit LSB executable, x86-64"*)
                echo "[make-disk] $dest ← $src: OK"
                ;;
            *)
                echo "[make-disk] $dest: unexpected file type: $file_info" >&2
                rm -f "$elf"
                exit 1
                ;;
        esac

        printf 'write %s %s\nquit\n' "$elf" "$dest" \
            | "$DEBUGFS" -w "$DISK_IMG" 2>&1 | grep -E '(inode|error)' || true
        rm -f "$elf"
    done

    # Verify
    echo "Created $DISK_IMG ($SIZE_MB MB, ext2)"
    echo "ext2 magic at offset 1080 (should be 53 EF):"
    dd if="$DISK_IMG" bs=1 skip=1080 count=2 2>/dev/null | hexdump -C
    echo "Root directory listing:"
    "$DEBUGFS" -R "ls /" "$DISK_IMG" 2>&1 | head -3
)

main "$@"
