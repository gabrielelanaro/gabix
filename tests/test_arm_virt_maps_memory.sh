#!/bin/sh

. "$(dirname "$0")/common.sh"

run_arm_serial_test virt "ARM virt maps memory" arm-virt-memory \
    "gabix arm virt memory mapped"
