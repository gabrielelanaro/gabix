#!/bin/sh

. "$(dirname "$0")/common.sh"

echo "=== TEST ARM virt maps memory ==="
kernel=$(sh "$REPO_ROOT/tests/support/build.sh" virt | tail -1)
out=$(mktemp /tmp/mini-os-test-arm-virt-memory.XXXXXX)
qemu=${QEMU_SYSTEM_ARM:-/tmp/gabix-qemu-arm/root/usr/bin/qemu-system-arm}

QEMU_MODULE_DIR=/tmp/gabix-qemu-arm/root/usr/lib/qemu \
"$TIMEOUT_CMD" "$QEMU_TIMEOUT" "$qemu" \
    -M virt \
    -cpu cortex-a15 \
    -smp 1 \
    -m 128M \
    -kernel "$kernel" \
    -semihosting-config enable=on,target=native \
    -display none \
    -audio none \
    -serial "file:$out" \
    -no-reboot
exit_code=$?

if [ "$exit_code" -eq 0 ] && grep -Fqx "gabix arm virt memory mapped" "$out"; then
    echo "[arm-virt-memory] PASS"
    rm "$out"
    exit 0
fi

echo "[arm-virt-memory] FAIL; serial log left at $out" >&2
exit 1
