#!/bin/sh
# Shared helpers for test scripts. Sourced by tests/test_*.sh.
#
# Provides:
#   build_kernel                           build the scenario-independent kernel
#   prepare_test_disk <fixture-source>     install a fixture as /init.elf
#   boot_qemu <output-log-path>           run QEMU with UDP host forwarding, capture serial
#   boot_qemu_no_hostfwd <output-log-path> run QEMU without a host port reservation
#   qemu_exit_was_success <qemu-exit-code> 0 if exit 33 (PASS), 1 otherwise
#   serial_contains <log-path> <pattern>  0 if pattern found in serial log
#
# Convention: each test_*.sh script calls these helpers, then exits 0 on
# pass or 1 on fail. tests/run.sh sources this file and runs every test.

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

boot_qemu_with_netdev() {
    out_log=$1
    netdev=$2
    qemu_log="${out_log}.qemu"

    if [ ! -f "$REPO_ROOT/$DISK_IMG" ]; then
        echo "[test] missing $DISK_IMG — run ./tests/support/build.sh x86-disk first" >&2
        return 1
    fi

    (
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
    ) > "$qemu_log" 2>&1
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

serial_contains() {
    log=$1
    pattern=$2
    grep -q "$pattern" "$log"
}
