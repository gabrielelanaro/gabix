#!/bin/sh

. "$(dirname "$0")/common.sh"

echo "=== TEST open shares cached file data and preserves console FDs ==="
prepare_test_disk tests/fixtures/open_shared_file.rs
build_kernel

out=$(mktemp /tmp/mini-os-test-open-shared-file.XXXXXX)
boot_qemu_no_hostfwd "$out"
exit_code=$QEMU_EXIT_CODE

if qemu_exit_was_success "$exit_code" \
   && grep -Fq "[open-test] stdout remains console" "$out"; then
    echo "[open-shared-file] PASS"
    rm "$out"
    exit 0
fi

echo "[open-shared-file] FAIL; serial log left at $out" >&2
exit 1
