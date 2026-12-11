#!/bin/sh

. "$(dirname "$0")/common.sh"

echo "=== TEST UDP echoes payload ==="
prepare_test_disk tests/fixtures/udp_echo.rs
build_kernel

out=$(mktemp /tmp/mini-os-test-udp-echo.XXXXXX)
start_x86_qemu_bg "$out" "user,id=n0,hostfwd=udp::5555-:5555"

if ! wait_for_serial "$out" "[echo_server] bound UDP port 5555"; then
    echo "[udp-echo] FAIL; guest did not bind port 5555; log left at $out" >&2
    exit 1
fi

if ! python3 <<'PY'
import socket

sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
sock.settimeout(0.25)
try:
    for payload in (b"mini-os-udp", bytes(range(256))):
        for _ in range(20):
            sock.sendto(payload, ("127.0.0.1", 5555))
            try:
                reply, _ = sock.recvfrom(2048)
            except TimeoutError:
                continue
            if reply == payload:
                break
        else:
            raise SystemExit("echo payload was not returned")
finally:
    sock.close()
PY
then
    echo "[udp-echo] FAIL; host did not receive matching payloads; log left at $out" >&2
    exit 1
fi

finish_x86_qemu_bg "$out" udp-echo
