#!/bin/sh
# Test-only component builds. The public builder is build-pi-image.py.
set -eu

support_dir=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
repo_root=$(CDPATH= cd -- "$support_dir/../.." && pwd)
script_dir="$repo_root/scripts/build"
. "$script_dir/image-components.sh"
. "$support_dir/disk-build.sh"

[ "$#" -gt 0 ] || { echo "Expected a test build target" >&2; exit 2; }
target=$1
shift
case "$target" in
    x86_64) cd "$repo_root"; exec cargo bootimage "$@" ;;
    arm-disk) arm_disk "$@" ;;
    x86-disk) x86_disk "$@" ;;
    virt|raspi2b|pi2-ab-bootloader|gabix-arm-pi2|pi2-sd-check)
        [ "$#" -eq 0 ] || { echo "Unexpected build arguments" >&2; exit 2; }
        arm_kernel "$target" ;;
    *) echo "Unknown test build target: $target" >&2; exit 2 ;;
esac
