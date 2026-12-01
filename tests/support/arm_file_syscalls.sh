#!/bin/sh

run_arm_file_syscalls() (
    set -eu
    board=$1
    cd "$REPO_ROOT"
    work=$(mktemp -d)
    disk="$work/root.img"
    serial="$work/serial.log"
    trap 'rm -f "$disk" "$serial"; rmdir "$work"' EXIT

    case "$board" in
        virt)
            set -- -cpu cortex-a15 -smp 1 -m 128M \
                -drive "file=$disk,format=raw,if=none,id=drv0" \
                -device virtio-blk-device,drive=drv0 -global virtio-mmio.force-legacy=false
            ;;
        raspi2b)
            set -- -drive "file=$disk,format=raw,if=sd"
            ;;
        *)
            echo "Unsupported ARM board: $board" >&2
            return 2
            ;;
    esac

    kernel=$(sh scripts/build/build.sh "$board")
    sh scripts/build/build.sh arm-disk tests/fixtures/arm_file_io.rs "$disk" >/dev/null
    if [ "$board" = raspi2b ]; then
        set -- python3 "$TESTS_DIR/support/run_until_pi_idle.py" "$QEMU_TIMEOUT" "${QEMU_SYSTEM_ARM:-qemu-system-arm}" "$@"
    else
        set -- "$TIMEOUT_CMD" "$QEMU_TIMEOUT" "${QEMU_SYSTEM_ARM:-qemu-system-arm}" "$@"
    fi
    if "$@" \
        -M "$board" -kernel "$kernel" \
        -semihosting-config enable=on,target=native \
        -display none -audio none -serial "file:$serial" -no-reboot && \
        grep -Fqx "[arm-file-io] stdout" "$serial" && \
        grep -Fqx "[arm-file-io] PASS" "$serial"; then
        echo "[$board-file-syscalls] PASS"
    else
        if [ -f "$serial" ]; then cat "$serial" >&2; fi
        return 1
    fi
)
