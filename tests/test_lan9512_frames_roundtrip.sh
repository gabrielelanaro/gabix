#!/bin/sh
set -eu

root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
binary=$(mktemp)
trap 'rm -f "$binary"' EXIT
rustc --edition 2021 --test "$root/tests/test_lan9512_frames.rs" -o "$binary"
"$binary"
