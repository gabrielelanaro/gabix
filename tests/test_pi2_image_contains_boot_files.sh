#!/bin/sh

. "$(dirname "$0")/common.sh"

echo "=== TEST Pi 2 image contains boot files ==="
temporary=$(mktemp -d /tmp/mini-os-pi2-image.XXXXXX)
firmware="$temporary/firmware"
image="$temporary/gabix-arm-pi2.img"
mkdir "$firmware"
printf 'test bootcode\n' >"$firmware/bootcode.bin"
printf 'test start firmware\n' >"$firmware/start.elf"
printf 'test fixup\n' >"$firmware/fixup.dat"
printf 'test cut-down firmware\n' >"$firmware/start_cd.elf"
printf 'test cut-down fixup\n' >"$firmware/fixup_cd.dat"

pi2_test_dir=$temporary
. "$REPO_ROOT/tests/pi2-build-inputs.sh"
PI_FIRMWARE_DIR="$firmware" python3 "$REPO_ROOT/scripts/build/build-pi-image.py" "$image" >/dev/null

if python3 "$REPO_ROOT/scripts/build/verify-pi2-image.py" "$image" >/dev/null; then
    echo "[pi2-sd-image] PASS"
    rm -rf "$temporary"
    exit 0
fi

echo "[pi2-sd-image] FAIL; image left at $image" >&2
exit 1
