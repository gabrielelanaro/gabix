#!/bin/sh

. "$(dirname "$0")/common.sh"

echo "=== TEST TCP loss triggers retransmit ==="
prepare_test_disk tests/fixtures/tcp_handshake.rs
build_kernel

out=$(mktemp /tmp/mini-os-test-tcp-loss.XXXXXX)
peer_log="${out}.peer"
PEER_SOCKET_PATH="${out}.sock"
trap cleanup_x86_qemu_bg EXIT INT TERM

python3 "$TESTS_DIR/support/tcp_loss_peer.py" "$PEER_SOCKET_PATH" >"$peer_log" 2>&1 &
PEER_BG_PID=$!

if ! wait_for_socket "$PEER_SOCKET_PATH"; then
    echo "[tcp-loss] FAIL; external peer did not start; log left at $peer_log" >&2
    exit 1
fi

start_x86_qemu_bg "$out" "stream,id=n0,server=off,addr.type=unix,addr.path=$PEER_SOCKET_PATH"

wait "$QEMU_BG_PID"
exit_code=$?
QEMU_BG_PID=""
wait "$PEER_BG_PID"
peer_exit=$?
PEER_BG_PID=""

if qemu_exit_was_success "$exit_code" \
    && [ "$peer_exit" -eq 0 ] \
    && grep -Fq "[peer] retransmission observed" "$peer_log" \
    && grep -Fq "[tcp-client] response arrived after retransmit" "$out"; then
    echo "[tcp-loss] PASS"
    trap - EXIT INT TERM
    cleanup_x86_qemu_bg
    rm -f "$out" "$peer_log"
    exit 0
fi

trap - EXIT INT TERM
cleanup_x86_qemu_bg
cat "$peer_log" >>"$out"
echo "[tcp-loss] FAIL; log left at $out" >&2
exit 1
