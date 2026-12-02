#!/bin/sh

. "$(dirname "$0")/common.sh"

echo "=== TEST Raspberry Pi 2B timer advances ==="
kernel=$(sh "$REPO_ROOT/tests/support/build.sh" raspi2b | tail -1)
out=$(mktemp /tmp/mini-os-test-raspi2b-timer.XXXXXX)
qemu=${QEMU_SYSTEM_ARM:-/tmp/gabix-qemu-arm/root/usr/bin/qemu-system-arm}

QEMU_MODULE_DIR=/tmp/gabix-qemu-arm/root/usr/lib/qemu \
python3 "$TESTS_DIR/support/run_until_pi_idle.py" "$QEMU_TIMEOUT" "$qemu" \
    -M raspi2b \
    -kernel "$kernel" \
    -semihosting-config enable=on,target=native \
    -display none \
    -audio none \
    -serial "file:$out" \
    -no-reboot
exit_code=$?

if [ "$exit_code" -eq 0 ] && grep -Fqx "gabix raspi2b timer advanced" "$out"; then
    echo "[raspi2b-timer] PASS"
    rm "$out"
    exit 0
fi

echo "[raspi2b-timer] FAIL; serial log left at $out" >&2
exit 1
