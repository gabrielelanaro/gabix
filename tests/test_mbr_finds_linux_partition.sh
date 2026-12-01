#!/bin/sh

. "$(dirname "$0")/common.sh"

echo "=== TEST MBR finds Linux partition ==="
host=$(rustc +stable -vV | sed -n 's/^host: //p')
if cargo +stable test --quiet --manifest-path "$REPO_ROOT/crates/gabix-kernel/Cargo.toml" \
    --target "$host" --test mbr_partitions; then
    echo "[mbr-partition] PASS"
    exit 0
fi

echo "[mbr-partition] FAIL" >&2
exit 1
