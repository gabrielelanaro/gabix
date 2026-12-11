#!/bin/sh

. "$(dirname "$0")/common.sh"

echo "=== TEST Raspberry Pi 2B reboots from userspace ==="
kernel=$(sh "$REPO_ROOT/tests/support/build.sh" raspi2b | tail -1)
disk=$(mktemp /tmp/mini-os-raspi2b-reboot.XXXXXX.img)
out=$(mktemp /tmp/mini-os-test-raspi2b-reboot.XXXXXX)

(cd "$REPO_ROOT" && sh tests/support/build.sh arm-disk tests/fixtures/arm_reboot.rs "$disk") >/dev/null

run_arm_qemu raspi2b-direct "$kernel" "$out" -drive "file=$disk,format=raw,if=sd"
exit_code=$?

if [ "$exit_code" -eq 0 ] &&
    grep -Fqx "gabix arm userspace rebooting" "$out"; then
    echo "[raspi2b-reboot] PASS"
    rm "$out" "$disk"
    exit 0
fi

echo "[raspi2b-reboot] FAIL; serial log left at $out" >&2
echo "[raspi2b-reboot] disk left at $disk" >&2
exit 1
