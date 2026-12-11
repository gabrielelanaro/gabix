#!/bin/sh

. "$(dirname "$0")/common.sh"

echo "=== TEST TCP echoes payload ==="
prepare_test_disk tests/fixtures/tcp_echo.rs
build_kernel

out=$(mktemp /tmp/mini-os-test-tcp-echo.XXXXXX)
start_x86_qemu_bg "$out" "user,id=n0,hostfwd=tcp:127.0.0.1:8080-:8080"

if ! wait_for_serial "$out" "[tcp-echo] listening"; then
    echo "[tcp-echo] FAIL; guest did not listen on port 8080; log left at $out" >&2
    exit 1
fi

if ! python3 <<'PY'
import socket

payload = b"mini-os-tcp\x00\xff" + bytes(range(64))
with socket.create_connection(("127.0.0.1", 8080), timeout=5) as sock:
    sock.sendall(payload)
    received = b""
    while len(received) < len(payload):
        chunk = sock.recv(len(payload) - len(received))
        if not chunk:
            break
        received += chunk
    if received != payload:
        raise SystemExit("echo payload was not returned")
    sock.shutdown(socket.SHUT_WR)
PY
then
    echo "[tcp-echo] FAIL; host did not receive the matching payload; log left at $out" >&2
    exit 1
fi

finish_x86_qemu_bg "$out" tcp-echo
