#!/bin/sh
# Shared helpers for test scripts. Sourced by tests/test_*.sh.
#
# Provides:
#   build_kernel                                    build the scenario-independent x86_64 kernel
#   prepare_test_disk <fixture-source>              install a fixture as /init.elf
#   boot_qemu <output-log-path>                     run x86_64 QEMU with UDP host forwarding
#   boot_qemu_no_hostfwd <output-log-path>          run x86_64 QEMU without a host port reservation
#   qemu_exit_was_success <qemu-exit-code>          0 if exit 33 (PASS), 1 otherwise
#   run_x86_fixture_test <title> <fixture> <tag> <hostfwd|no_hostfwd> [marker ...]
#   start_x86_qemu_bg <out-log> <netdev>            start x86_64 QEMU in background with cleanup trap
#   wait_for_serial <out-log> <pattern>             wait up to 20s for pattern in serial log
#   finish_x86_qemu_bg <out-log> <tag>              wait for background x86_64 QEMU and report result
#   wait_for_socket <socket-path>                   wait up to 2s for a Unix socket to appear
#   resolve_qemu_arm                                locate qemu-system-arm and optional module dir
#   run_arm_qemu <virt|raspi2b|raspi2b-direct> <kernel> <out-log> [extra-qemu-args...]
#   run_arm_serial_test <target> <title> <tag> <marker1> [marker2 ...]
#   run_arm_net_peer_test <target> <title> <tag> <peer-script> [serial-marker] [peer-marker]
#
# Convention: each test_*.sh script calls these helpers, then exits 0 on
# pass or 1 on fail. tests/run.sh runs every test_*.sh script.

# Default timeout for QEMU runs (seconds). Most tests should finish in 5-15s;
# anything past 30s is almost certainly a hang.
QEMU_TIMEOUT=${QEMU_TIMEOUT:-30}

# Pick the right `timeout` coreutil. macOS doesn't ship one; users install
# `gtimeout` via `brew install coreutils`. Linux distributions have `timeout`
# in coreutils already.
if command -v timeout >/dev/null 2>&1; then
    TIMEOUT_CMD=timeout
elif command -v gtimeout >/dev/null 2>&1; then
    TIMEOUT_CMD=gtimeout
else
    echo "[common] neither 'timeout' nor 'gtimeout' found." >&2
    echo "[common]   Linux: already in coreutils" >&2
    echo "[common]   macOS: brew install coreutils" >&2
    exit 1
fi

DISK_IMG=disk.img
KERNEL=target/x86_64-gabix-qemu/debug/bootimage-gabix-x86_64.bin

# Resolve repo root (parent of tests/).
TESTS_DIR=$(cd "$(dirname "$0")" && pwd)
REPO_ROOT=$(cd "$TESTS_DIR/.." && pwd)

build_kernel() {
    echo "[test] building kernel"
    (
        cd "$REPO_ROOT"
        sh tests/support/build.sh x86_64 --target crates/gabix-x86_64/x86_64-gabix-qemu.json 2>&1 | tail -3
    )
}

prepare_test_disk() {
    fixture=$1
    echo "[test] installing $fixture as /init.elf"
    (cd "$REPO_ROOT" && sh tests/support/build.sh x86-disk "$fixture" "$DISK_IMG") >/dev/null
}

# Boot QEMU with isa-debug-exit. Captures serial + QEMU's own stderr to $1.
# Returns QEMU's exit code via global QEMU_EXIT_CODE.
boot_qemu() {
    boot_qemu_with_netdev "$1" "user,id=n0,hostfwd=udp::5555-:5555"
}

# ICMP and the lower networking lessons need slirp networking, but they do
# not need host-to-guest UDP. Avoid reserving port 5555 for those tests.
boot_qemu_no_hostfwd() {
    boot_qemu_with_netdev "$1" "user,id=n0"
}

_run_x86_qemu() {
    out_log=$1
    netdev=$2
    cd "$REPO_ROOT"
    # `timeout` kills QEMU if it hangs. Without isa-debug-exit firing,
    # the only ways QEMU ends are: guest writes to 0xf4 (clean exit),
    # or timeout kills it (hang). The `-no-reboot` flag ensures triple
    # faults terminate instead of rebooting the guest.
    "$TIMEOUT_CMD" "$QEMU_TIMEOUT" qemu-system-x86_64 \
        -drive format=raw,file="$KERNEL" \
        -drive file="$DISK_IMG",format=raw,if=none,id=drv0 \
        -device virtio-blk-pci,drive=drv0 \
        -netdev "$netdev" \
        -device virtio-net-pci,netdev=n0,disable-legacy=on,disable-modern=off \
        -device isa-debug-exit,iobase=0xf4,iosize=0x04 \
        -display none \
        -serial "file:$out_log" \
        -no-reboot
}

boot_qemu_with_netdev() {
    out_log=$1
    netdev=$2
    qemu_log="${out_log}.qemu"

    if [ ! -f "$REPO_ROOT/$DISK_IMG" ]; then
        echo "[test] missing $DISK_IMG — run ./tests/support/build.sh x86-disk first" >&2
        return 1
    fi

    (_run_x86_qemu "$out_log" "$netdev") > "$qemu_log" 2>&1
    QEMU_EXIT_CODE=$?

    # QEMU owns the serial file, so guest bytes survive a timeout. Append
    # emulator diagnostics afterward so callers still inspect one log path.
    if [ -s "$qemu_log" ]; then
        cat "$qemu_log" >> "$out_log"
    fi
    rm -f "$qemu_log"

    # 124 = timeout killed QEMU (didn't exit cleanly within the window).
    # 137 = SIGKILL (kill -9); shouldn't happen but log if it does.
    if [ "$QEMU_EXIT_CODE" -eq 124 ]; then
        echo "[test] QEMU timed out after ${QEMU_TIMEOUT}s — likely a hang" >&2
    fi
}

# QEMU exit code 33 means isa-debug-exit was written with 0x10 (success).
# Anything else (including 124 from timeout) is a failure.
qemu_exit_was_success() {
    [ "$1" -eq 33 ]
}

run_x86_fixture_test() {
    title=$1
    fixture=$2
    tag=$3
    net_mode=$4
    shift 4

    echo "=== TEST $title ==="
    prepare_test_disk "$fixture"
    build_kernel

    out=$(mktemp "/tmp/mini-os-test-${tag}.XXXXXX")
    if [ "$net_mode" = "no_hostfwd" ]; then
        boot_qemu_no_hostfwd "$out" || true
    else
        boot_qemu "$out" || true
    fi

    ok=0
    if qemu_exit_was_success "$QEMU_EXIT_CODE"; then
        ok=1
        for marker in "$@"; do
            if ! grep -Fq "$marker" "$out"; then
                ok=0
                break
            fi
        done
    fi

    if [ "$ok" -eq 1 ]; then
        echo "[$tag] PASS"
        rm "$out"
        return 0
    fi

    echo "[$tag] FAIL; serial log left at $out" >&2
    return 1
}

QEMU_BG_PID=""
QEMU_BG_OUT=""
QEMU_BG_LOG=""
PEER_BG_PID=""
PEER_SOCKET_PATH=""

cleanup_x86_qemu_bg() {
    if [ -n "$QEMU_BG_PID" ] && kill -0 "$QEMU_BG_PID" 2>/dev/null; then
        kill "$QEMU_BG_PID" 2>/dev/null || true
        wait "$QEMU_BG_PID" 2>/dev/null || true
    fi
    if [ -n "$PEER_BG_PID" ] && kill -0 "$PEER_BG_PID" 2>/dev/null; then
        kill "$PEER_BG_PID" 2>/dev/null || true
        wait "$PEER_BG_PID" 2>/dev/null || true
    fi
    if [ -n "$PEER_SOCKET_PATH" ]; then
        rm -f "$PEER_SOCKET_PATH"
    fi
    if [ -n "$QEMU_BG_LOG" ] && [ -s "$QEMU_BG_LOG" ] && [ -n "$QEMU_BG_OUT" ]; then
        cat "$QEMU_BG_LOG" >> "$QEMU_BG_OUT"
    fi
    if [ -n "$QEMU_BG_LOG" ]; then
        rm -f "$QEMU_BG_LOG"
    fi
}

start_x86_qemu_bg() {
    QEMU_BG_OUT=$1
    netdev=$2
    QEMU_BG_LOG="${QEMU_BG_OUT}.qemu"
    trap cleanup_x86_qemu_bg EXIT INT TERM
    (_run_x86_qemu "$QEMU_BG_OUT" "$netdev") >"$QEMU_BG_LOG" 2>&1 &
    QEMU_BG_PID=$!
}

wait_for_serial() {
    out_log=$1
    pattern=$2
    i=0
    while [ "$i" -lt 400 ]; do
        if grep -Fq "$pattern" "$out_log" 2>/dev/null; then
            return 0
        fi
        if [ -n "$QEMU_BG_PID" ] && ! kill -0 "$QEMU_BG_PID" 2>/dev/null; then
            return 1
        fi
        sleep 0.05
        i=$((i + 1))
    done
    return 1
}

finish_x86_qemu_bg() {
    out_log=$1
    tag=$2
    wait "$QEMU_BG_PID"
    exit_code=$?
    QEMU_BG_PID=""

    if qemu_exit_was_success "$exit_code"; then
        echo "[$tag] PASS"
        trap - EXIT INT TERM
        cleanup_x86_qemu_bg
        rm -f "$out_log"
        return 0
    fi

    echo "[$tag] FAIL; serial log left at $out_log" >&2
    return 1
}

wait_for_socket() {
    socket_path=$1
    i=0
    while [ "$i" -lt 100 ] && [ ! -S "$socket_path" ]; do
        sleep 0.02
        i=$((i + 1))
    done
    [ -S "$socket_path" ]
}

resolve_qemu_arm() {
    if [ -n "${QEMU_SYSTEM_ARM:-}" ]; then
        QEMU_ARM=$QEMU_SYSTEM_ARM
    elif command -v qemu-system-arm >/dev/null 2>&1; then
        QEMU_ARM=$(command -v qemu-system-arm)
    else
        QEMU_ARM=/tmp/gabix-qemu-arm/root/usr/bin/qemu-system-arm
    fi
    if [ -z "${QEMU_MODULE_DIR:-}" ] && [ -d /tmp/gabix-qemu-arm/root/usr/lib/qemu ]; then
        QEMU_MODULE_DIR=/tmp/gabix-qemu-arm/root/usr/lib/qemu
        export QEMU_MODULE_DIR
    fi
}

run_arm_qemu() {
    target=$1
    kernel=$2
    out_log=$3
    shift 3
    resolve_qemu_arm
    case "$target" in
        virt)
            "$TIMEOUT_CMD" "$QEMU_TIMEOUT" "$QEMU_ARM" \
                -M virt -cpu cortex-a15 -smp 1 -m 128M \
                -kernel "$kernel" "$@" \
                -semihosting-config enable=on,target=native \
                -display none -audio none -serial "file:$out_log" -no-reboot
            ;;
        raspi2b)
            python3 "$TESTS_DIR/support/run_until_pi_idle.py" "$QEMU_TIMEOUT" "$QEMU_ARM" \
                -M raspi2b -kernel "$kernel" "$@" \
                -semihosting-config enable=on,target=native \
                -display none -audio none -serial "file:$out_log" -no-reboot
            ;;
        raspi2b-direct)
            "$TIMEOUT_CMD" "$QEMU_TIMEOUT" "$QEMU_ARM" \
                -M raspi2b -kernel "$kernel" "$@" \
                -semihosting-config enable=on,target=native \
                -display none -audio none -serial "file:$out_log" -no-reboot
            ;;
        *)
            echo "[common] unknown ARM target: $target" >&2
            return 2
            ;;
    esac
}

run_arm_serial_test() {
    target=$1
    title=$2
    tag=$3
    shift 3

    echo "=== TEST $title ==="
    kernel=$(sh "$REPO_ROOT/tests/support/build.sh" "$target" | tail -1)
    out=$(mktemp "/tmp/mini-os-test-${tag}.XXXXXX")

    run_arm_qemu "$target" "$kernel" "$out"
    exit_code=$?

    ok=0
    if [ "$exit_code" -eq 0 ]; then
        ok=1
        for marker in "$@"; do
            if ! grep -Fqx "$marker" "$out"; then
                ok=0
                break
            fi
        done
    fi

    if [ "$ok" -eq 1 ]; then
        echo "[$tag] PASS"
        rm "$out"
        return 0
    fi

    echo "[$tag] FAIL; serial log left at $out" >&2
    return 1
}

run_arm_net_peer_test() {
    target=$1
    title=$2
    tag=$3
    peer_script=$4
    serial_marker=${5:-}
    peer_marker=${6:-}

    echo "=== TEST $title ==="
    kernel=$(sh "$REPO_ROOT/tests/support/build.sh" "$target" | tail -1)
    out=$(mktemp "/tmp/mini-os-test-${tag}.XXXXXX")
    peer_log="${out}.peer"
    qemu_log="${out}.qemu"
    socket_path="${out}.sock"
    peer_pid=""

    _peer_cleanup() {
        if [ -n "$peer_pid" ] && kill -0 "$peer_pid" 2>/dev/null; then
            kill "$peer_pid" 2>/dev/null || true
            wait "$peer_pid" 2>/dev/null || true
        fi
        rm -f "$socket_path"
    }
    trap _peer_cleanup EXIT INT TERM

    python3 "$TESTS_DIR/support/$peer_script" "$socket_path" >"$peer_log" 2>&1 &
    peer_pid=$!
    wait_for_socket "$socket_path" || true

    if [ "$target" = "virt" ]; then
        run_arm_qemu virt "$kernel" "$out" \
            -netdev "stream,id=n0,server=off,addr.type=unix,addr.path=$socket_path" \
            -device virtio-net-device,netdev=n0,mac=52:54:00:12:34:56 \
            -global virtio-mmio.force-legacy=false >"$qemu_log" 2>&1
    else
        run_arm_qemu raspi2b "$kernel" "$out" \
            -netdev "stream,id=n0,server=off,addr.type=unix,addr.path=$socket_path" \
            -device usb-net,netdev=n0,mac=52:54:00:12:34:56 >"$qemu_log" 2>&1
    fi
    exit_code=$?

    wait "$peer_pid"
    peer_exit=$?
    peer_pid=""

    ok=0
    if [ "$exit_code" -eq 0 ] && [ "$peer_exit" -eq 0 ]; then
        ok=1
        if [ -n "$serial_marker" ] && ! grep -Fqx "$serial_marker" "$out"; then
            ok=0
        fi
        if [ -n "$peer_marker" ] && ! grep -Fq "$peer_marker" "$peer_log"; then
            ok=0
        fi
    fi

    if [ "$ok" -eq 1 ]; then
        echo "[$tag] PASS"
        trap - EXIT INT TERM
        _peer_cleanup
        rm -f "$out" "$peer_log" "$qemu_log"
        return 0
    fi

    cat "$peer_log" "$qemu_log" >>"$out"
    echo "[$tag] FAIL; log left at $out" >&2
    return 1
}
