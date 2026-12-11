#!/bin/sh

. "$(dirname "$0")/common.sh"

run_arm_serial_test virt "ARM virt isolates processes" arm-virt-isolation \
    "gabix arm isolated userspace processes passed" \
    "gabix arm user faults contained; peer process survived"
