#!/bin/sh

. "$(dirname "$0")/common.sh"

echo "=== TEST Raspberry Pi 2B builds hardware kernel ==="
pi2_test_dir=$(mktemp -d)
trap 'rm -rf "$pi2_test_dir"' EXIT
. "$REPO_ROOT/tests/pi2-build-inputs.sh"
image=$(sh "$REPO_ROOT/tests/support/build.sh" gabix-arm-pi2)
toolchain=$(rustc --print sysroot)
rust_host=$(rustc -vV | sed -n 's/^host: //p')
readobj="$toolchain/lib/rustlib/$rust_host/bin/llvm-readobj"
elf="$(dirname "$image")/gabix-arm-pi2"

if [ "$(basename "$image")" = "gabix-arm-pi2.img" ] &&
    [ -s "$image" ] &&
    "$readobj" --file-header "$elf" | grep -Fq "Entry: 0x100000"; then
    echo "[raspi2b-hardware-kernel] PASS"
    exit 0
fi

echo "[raspi2b-hardware-kernel] FAIL" >&2
exit 1
