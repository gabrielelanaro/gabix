#!/bin/sh

. "$(dirname "$0")/common.sh"

echo "=== TEST poll reports ready sockets ==="
prepare_test_disk tests/fixtures/nonblocking_echo.rs
build_kernel

out=$(mktemp /tmp/mini-os-test-poll.XXXXXX)
start_x86_qemu_bg "$out" "user,id=n0,hostfwd=udp::5555-:5555,hostfwd=udp::7777-:7777"

if ! wait_for_serial "$out" "[nonblocking] bound UDP ports 5555 and 7777"; then
    echo "[poll] FAIL; guest sockets were not ready; log left at $out" >&2
    exit 1
fi

if ! python3 <<'PY'
import socket

for port, payload in ((7777, b"second-socket"), (5555, b"first-socket")):
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as sock:
        sock.settimeout(0.25)
        for _ in range(20):
            sock.sendto(payload, ("127.0.0.1", port))
            try:
                reply, _ = sock.recvfrom(2048)
            except TimeoutError:
                continue
            if reply == payload:
                break
        else:
            raise SystemExit(f"socket {port} did not echo its payload")
PY
then
    echo "[poll] FAIL; a ready socket did not echo its payload; log left at $out" >&2
    exit 1
fi

finish_x86_qemu_bg "$out" poll
