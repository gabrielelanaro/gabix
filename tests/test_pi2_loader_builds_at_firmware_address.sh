#!/bin/sh

set -eu

repo_root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
image=$(sh "$repo_root/tests/support/build.sh" pi2-ab-bootloader)
rust_sysroot=$(rustc --print sysroot)
rust_host=$(rustc -vV | sed -n 's/^host: //p')
readobj="$rust_sysroot/lib/rustlib/$rust_host/bin/llvm-readobj"
elf="$repo_root/target/arm-legacy/armv7a-none-eabihf/debug/pi2-ab-bootloader"

# Catch accidental linkage of the ARM kernel heap or allocation entry points.
nm="$rust_sysroot/lib/rustlib/$rust_host/bin/llvm-nm"
symbols=$("$nm" --demangle "$elf")
if printf '%s\n' "$symbols" | grep -Eq 'HEAP_STORAGE|IrqLockedHeap|linked_list_allocator::|__rust_(alloc|realloc)|NoHeap.*::alloc'; then
    echo "[pi2-loader-build] unexpected heap symbols in bootloader" >&2
    exit 1
fi

if [ "$(basename "$image")" = "kernel-pi2-ab-bootloader.img" ] &&
    [ -s "$image" ] &&
    "$readobj" --file-header "$elf" | grep -Fq "Entry: 0x8000"; then
    echo "[pi2-loader-build] PASS"
    exit 0
fi

echo "[pi2-loader-build] FAIL" >&2
exit 1
