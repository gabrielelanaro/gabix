#!/bin/sh

. "$(dirname "$0")/common.sh"

echo "=== TEST Raspberry Pi 2B reads block ==="
kernel=$(sh "$REPO_ROOT/tests/support/build.sh" raspi2b | tail -1)
disk=$(mktemp /tmp/mini-os-raspi2b-block.XXXXXX.img)
out=$(mktemp /tmp/mini-os-test-raspi2b-block.XXXXXX)

truncate -s 1M "$disk"
printf 'GABIXPI2' | dd of="$disk" bs=1 seek=512 conv=notrunc 2>/dev/null

run_arm_qemu raspi2b "$kernel" "$out" -drive "file=$disk,format=raw,if=sd"
exit_code=$?

rm -f "$disk"

if [ "$exit_code" -eq 0 ] && grep -Fqx "gabix raspi2b block read" "$out"; then
    echo "[raspi2b-block] PASS"
    rm "$out"
    exit 0
fi

echo "[raspi2b-block] FAIL; serial log left at $out" >&2
exit 1
