#!/bin/sh

. "$(dirname "$0")/common.sh"

run_arm_serial_test virt "ARM virt boots in QEMU" arm-virt-boot \
    "gabix arm virt booted"
