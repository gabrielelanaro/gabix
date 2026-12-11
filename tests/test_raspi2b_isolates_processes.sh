#!/bin/sh

. "$(dirname "$0")/common.sh"

run_arm_serial_test raspi2b "Raspberry Pi 2B isolates processes" raspi2b-isolation \
    "gabix arm isolated userspace processes passed" \
    "gabix arm user faults contained; peer process survived"
