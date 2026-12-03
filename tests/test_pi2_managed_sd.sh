#!/bin/sh
# Exercise runtime management storage discovery on disposable cards.
set -eu
root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
cd "$root"
umask 077
tmp=$(mktemp -d "${TMPDIR:-/tmp}/gabix-managed-sd.XXXXXXXX")
trap 'rm -rf "$tmp"' EXIT
elf=$(GABIX_ARM_PROFILE=release sh tests/support/build.sh raspi2b)
python3 tests/support/pi2_managed_sd.py "$tmp" "$elf"
