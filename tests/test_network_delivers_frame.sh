#!/bin/sh

. "$(dirname "$0")/common.sh"

echo "=== TEST network delivers frame ==="
prepare_test_disk tests/fixtures/udp_echo.rs
build_kernel

out=$(mktemp /tmp/mini-os-test-network-frame.XXXXXX)
start_x86_qemu_bg "$out" "user,id=n0,hostfwd=udp::5555-:5555"

if ! wait_for_serial "$out" "[echo_server] bound UDP port 5555"; then
    echo "[network-frame] FAIL; guest was not ready to receive; log left at $out" >&2
    exit 1
fi

python3 <<'PY'
import socket
import time

with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as sock:
    for _ in range(20):
        sock.sendto(b"mini-os-network-frame", ("127.0.0.1", 5555))
        time.sleep(0.05)
PY

finish_x86_qemu_bg "$out" network-frame
