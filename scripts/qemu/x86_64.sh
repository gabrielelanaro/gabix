#!/bin/sh
# Launch Gabix in QEMU with the virtio-blk disk attached.
#
# Builds the bootimage first (cargo bootimage), then launches QEMU with two
# drives: the kernel bootimage and the raw disk image. Serial output goes to
# stdout. Ctrl-C to stop, or the kernel halts and you kill QEMU manually.
#
# Usage:
#   ./scripts/qemu/x86_64.sh             # interactive, blocks until you kill it
#
# For automated testing with a fixed timeout, wrap with shell tooling:
#   (./scripts/qemu/x86_64.sh &) ; sleep 10 ; pkill -f qemu-system

set -e

DISK_IMG=disk.img
KERNEL=target/x86_64-gabix/debug/bootimage-gabix-x86_64.bin

if [ ! -f "$DISK_IMG" ]; then
    echo "Run ./tests/support/build.sh x86-disk first to create $DISK_IMG" >&2
    exit 1
fi

# Build the bootimage fresh
sh tests/support/build.sh x86_64

# Launch QEMU with both drives plus the Lesson 19 virtio-net card.
#   - First -drive: the kernel bootimage (bootloader sees this as the boot disk)
#   - Second -drive + -device: the virtio-blk-pci disk (kernel discovers via PCI)
#   - netdev + virtio-net-pci: QEMU user-mode network, UDP port 5555 forwarded in
exec qemu-system-x86_64 \
    -drive format=raw,file="$KERNEL" \
    -drive file="$DISK_IMG",format=raw,if=none,id=drv0 \
    -device virtio-blk-pci,drive=drv0 \
    -netdev user,id=n0,hostfwd=udp::5555-:5555 \
    -device virtio-net-pci,netdev=n0,disable-legacy=on,disable-modern=off \
    -display none \
    -serial stdio \
    -no-reboot
